//! Tests for the request-boundary proxy reconcile (#3520).
//!
//! Each case drives the real `reconcile_proxy_bindings` against a proxy
//! inserted into a real `MCPServiceProxyManager`, so the decision and the
//! rebuild it triggers are the production ones — no stubbed comparison.

use super::reconcile_proxy_bindings;
use crate::agent::lifecycle::creation::test_support::init_isolated_test_env;
use crate::agent::llm::prompt::CachedPromptSnapshot;
use crate::agent::state::{build_test_session, AgentSession};
use crate::agent::AgentConfig;
use crate::mcp::builtin::BuiltinMCPServer;
use crate::mcp::schema::JSONSchema;
use crate::mcp::service_proxy::MCPServiceProxy;
use crate::mcp::types::{MCPResult, MCPTool};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Minimal builtin server so a proxy can hold named builtin tool IDs without
/// the real service's database fixtures.
#[derive(Debug)]
struct FakeServer {
    name: String,
}

#[async_trait]
impl BuiltinMCPServer for FakeServer {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        "test server"
    }

    fn tools(&self) -> Vec<MCPTool> {
        vec![MCPTool {
            name: format!("{}__noop", self.name),
            title: None,
            description: "noop".to_string(),
            input_schema: JSONSchema::null(),
            output_schema: None,
            annotations: None,
            libragent_wait: None,
        }]
    }

    async fn call_tool(
        &self,
        _tool_name: &str,
        _args: Value,
        _session_id: Option<String>,
    ) -> Result<MCPResult, String> {
        Ok(MCPResult::success("ok"))
    }
}

async fn fake_proxy(
    session_id: &str,
    builtin_ids: &[&str],
    server_ids: &[&str],
) -> MCPServiceProxy {
    let servers: Vec<(String, Box<dyn BuiltinMCPServer>)> = builtin_ids
        .iter()
        .map(|id| {
            (
                id.to_string(),
                Box::new(FakeServer {
                    name: id.to_string(),
                }) as Box<dyn BuiltinMCPServer>,
            )
        })
        .collect();
    // `for_test` leaves the configured server IDs empty; set them so the case
    // can describe a proxy that was configured for external servers.
    let proxy = MCPServiceProxy::for_test(session_id, servers);
    proxy
        .set_configured_mcp_server_ids(server_ids.iter().map(|id| id.to_string()).collect())
        .await;
    proxy
}

/// Stand up the tenant a real `create_proxy` rebuild needs: a stored session
/// row whose assistant resolves the builtin servers this proxy is rebuilt with.
async fn init_rebuildable_session(
    db: &Arc<sea_orm::DatabaseConnection>,
    session_id: &str,
) -> Arc<dyn crate::repositories::SessionRepository> {
    use crate::repositories::assistant_repository::AssistantRepository;
    use crate::repositories::{SessionMetadata, SqliteSessionRepository};

    let db = db.as_ref().clone();
    crate::state::set_database_connection(db.clone());
    let repo: Arc<dyn crate::repositories::SessionRepository> =
        Arc::new(SqliteSessionRepository::new(db.clone()));
    crate::state::set_session_repository(SqliteSessionRepository::new(db));

    crate::state::get_assistant_repository()
        .create_assistant(
            "assistant-reconcile".to_string(),
            "Reconcile".to_string(),
            serde_json::json!({
                "systemPrompt": "base",
                "allowedBuiltInServiceAliases": ["planning"]
            })
            .to_string(),
        )
        .await
        .expect("assistant row");

    let mut metadata = SessionMetadata::test_fixture(session_id);
    metadata.assistant_id = Some("assistant-reconcile".to_string());
    repo.upsert_session(&metadata).await.expect("session row");

    repo
}

fn active_with(session: AgentSession) -> Arc<RwLock<HashMap<String, AgentSession>>> {
    let mut map = HashMap::new();
    map.insert(session.metadata.id.clone(), session);
    Arc::new(RwLock::new(map))
}

fn snapshot_with(prefix: &str) -> CachedPromptSnapshot {
    CachedPromptSnapshot {
        source_key: "test-key".to_string(),
        stable_prefix: prefix.to_string(),
        cacheable_context: None,
        tools: None,
    }
}

fn cached_prefix_of(sessions: &HashMap<String, AgentSession>, session_id: &str) -> Option<String> {
    sessions
        .get(session_id)
        .expect("session")
        .cached_stable_prompt
        .try_read()
        .ok()
        .and_then(|guard| {
            guard
                .as_ref()
                .map(|snapshot| snapshot.stable_prefix.clone())
        })
}

fn config_with(builtin: &[&str], server_ids: &[&str]) -> AgentConfig {
    let mut config = AgentConfig::default();
    config.allowed_built_in_service_aliases = Some(
        builtin
            .iter()
            .filter_map(|alias| {
                crate::mcp::builtin::service_id::BuiltinServiceId::from_alias(alias)
            })
            .collect(),
    );
    config.mcp_server_ids = server_ids.iter().map(|id| id.to_string()).collect();
    config
}

/// A proxy whose bindings already match the resolved config is left alone: the
/// happy path must not call `create_proxy` (no database read, no runtime-state
/// emit) and must not touch the prompt cache.
#[tokio::test]
async fn matching_bindings_are_left_alone() {
    let _lock = crate::state::lock_test_global_state().await;
    let env = init_isolated_test_env().await;

    let session = build_test_session("reconcile-happy");
    let session_id = session.metadata.id.clone();
    *session.cached_stable_prompt.write().await = Some(snapshot_with("cached"));
    let active = active_with(session);

    // `extract_builtin_tool_ids` unions the core services, so build the config
    // first and give the proxy exactly the IDs it resolves to.
    let config = config_with(&["planning", "browser"], &[]);
    let expected_builtin = crate::agent::tools::extract_builtin_tool_ids(&config);
    let expected_refs: Vec<&str> = expected_builtin.iter().map(String::as_str).collect();
    let proxy = fake_proxy(&session_id, &expected_refs, &[]).await;
    env.proxy_manager
        .insert_proxy_for_test(&session_id, Arc::new(proxy))
        .await;

    let rebuilt = reconcile_proxy_bindings(&env.proxy_manager, &session_id, &config)
        .await
        .expect("matching bindings reconcile cleanly");

    assert!(!rebuilt, "matching bindings must not trigger a rebuild");
    let sessions = active.read().await;
    assert_eq!(
        cached_prefix_of(&sessions, &session_id),
        Some("cached".to_string()),
        "the happy path must not invalidate the prompt cache"
    );
}

/// A proxy built for a narrower builtin set than the session now resolves to is
/// rebuilt before the request continues, and the frozen prompt snapshot is
/// kept (#3792) so a background divergence cannot cost the cache prefix.
#[tokio::test]
async fn a_stale_proxy_is_rebuilt_and_the_prompt_snapshot_kept() {
    let _lock = crate::state::lock_test_global_state().await;
    let env = init_isolated_test_env().await;

    let session = build_test_session("reconcile-stale");
    let session_id = session.metadata.id.clone();
    *session.cached_stable_prompt.write().await = Some(snapshot_with("cached"));
    let active = active_with(session);
    init_rebuildable_session(&env.db, &session_id).await;

    let config = config_with(&["planning", "browser"], &[]);
    let expected_builtin = crate::agent::tools::extract_builtin_tool_ids(&config);
    assert!(
        expected_builtin.len() > 1,
        "the fixture needs a multi-service config"
    );
    // The live proxy holds only the first ID, so it cannot match the config.
    let proxy = fake_proxy(&session_id, &[expected_builtin[0].as_str()], &[]).await;
    env.proxy_manager
        .insert_proxy_for_test(&session_id, Arc::new(proxy))
        .await;

    let rebuilt = reconcile_proxy_bindings(&env.proxy_manager, &session_id, &config)
        .await
        .expect("the rebuild is attempted");

    assert!(rebuilt, "a divergent proxy must be rebuilt");
    let sessions = active.read().await;
    assert_eq!(
        cached_prefix_of(&sessions, &session_id),
        Some("cached".to_string()),
        "the frozen prompt snapshot must survive the proxy rebuild"
    );
}

/// The second pass over the rebuilt proxy matches, so the reconcile converges
/// instead of rebuilding on every turn.
#[tokio::test]
async fn a_rebuilt_proxy_converges_on_the_next_request() {
    let _lock = crate::state::lock_test_global_state().await;
    let env = init_isolated_test_env().await;

    let session = build_test_session("reconcile-converges");
    let session_id = session.metadata.id.clone();
    init_rebuildable_session(&env.db, &session_id).await;

    let config = config_with(&["planning"], &[]);
    let expected_builtin = crate::agent::tools::extract_builtin_tool_ids(&config);
    let proxy = fake_proxy(&session_id, &[expected_builtin[0].as_str()], &[]).await;
    env.proxy_manager
        .insert_proxy_for_test(&session_id, Arc::new(proxy))
        .await;

    assert!(
        reconcile_proxy_bindings(&env.proxy_manager, &session_id, &config)
            .await
            .expect("first pass rebuilds"),
        "first pass rebuilds the divergent proxy"
    );

    let second = reconcile_proxy_bindings(&env.proxy_manager, &session_id, &config)
        .await
        .expect("second pass reconciles cleanly");
    assert!(
        !second,
        "the rebuilt proxy must match, or the reconcile would loop forever"
    );
}

/// An override that adds an external server ID which cannot be loaded is the
/// convergence trap: `create_proxy` takes the `Reuse` path because the live
/// server *names* do not change, so the requested IDs must be recorded there or
/// the reconcile would rebuild on every single turn.
#[tokio::test]
async fn a_dropped_unresolvable_server_id_converges_on_the_next_request() {
    let _lock = crate::state::lock_test_global_state().await;
    let env = init_isolated_test_env().await;

    let session = build_test_session("reconcile-reuse-converges");
    let session_id = session.metadata.id.clone();
    init_rebuildable_session(&env.db, &session_id).await;

    // The session now names an external server whose row does not exist, so no
    // config loads and the live server names stay empty.
    let config = config_with(&["planning"], &["missing-server-id"]);
    let expected_builtin = crate::agent::tools::extract_builtin_tool_ids(&config);
    let expected_refs: Vec<&str> = expected_builtin.iter().map(String::as_str).collect();
    // The live proxy already has the right builtins but no external IDs, which
    // is exactly the state a `Reuse` rebuild leaves behind.
    let proxy = fake_proxy(&session_id, &expected_refs, &[]).await;
    env.proxy_manager
        .insert_proxy_for_test(&session_id, Arc::new(proxy))
        .await;

    assert!(
        reconcile_proxy_bindings(&env.proxy_manager, &session_id, &config)
            .await
            .expect("first pass records the requested IDs"),
        "the ID-level mismatch must trigger the reconcile once"
    );

    let second = reconcile_proxy_bindings(&env.proxy_manager, &session_id, &config)
        .await
        .expect("second pass reconciles cleanly");
    assert!(
        !second,
        "the Reuse path must record the requested IDs, or every turn would rebuild"
    );
}

/// A session with no live proxy is the workflow-start path's concern, not a
/// divergence: the reconcile must stay out of the way.
#[tokio::test]
async fn a_missing_proxy_is_not_a_divergence() {
    let _lock = crate::state::lock_test_global_state().await;
    let env = init_isolated_test_env().await;

    let session = build_test_session("reconcile-no-proxy");
    let session_id = session.metadata.id.clone();

    let config = config_with(&["planning"], &[]);
    let rebuilt = reconcile_proxy_bindings(&env.proxy_manager, &session_id, &config)
        .await
        .expect("no proxy is not an error");

    assert!(!rebuilt, "a missing proxy must not trigger a rebuild here");
}
