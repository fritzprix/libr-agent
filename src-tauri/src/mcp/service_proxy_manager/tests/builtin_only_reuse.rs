//! Builtins-only proxy recreate regression tests (issue #3521).
//!
//! When only the builtin tool set changes and the external server set stays
//! the same, the proxy must be rebuilt around the SAME external session
//! managers and tool caches, reusing the still-enabled builtin server
//! instances. When the external server set changes, the old behaviour (full
//! recreate) must survive.

use super::*;

use crate::agent::events::{AgentEvent, AgentEventDispatcher};

fn mock_server_path() -> String {
    std::env::current_dir()
        .expect("test cwd")
        .join("tests")
        .join("mock_server.py")
        .to_string_lossy()
        .into_owned()
}

fn stdio_server_config_json() -> String {
    json!({
        "transport": {
            "type": "stdio",
            "command": "python3",
            "args": [mock_server_path()],
            "env": { "MOCK_SERVER_EMIT_TOOLS": "1" }
        }
    })
    .to_string()
}

async fn insert_external_server(manager: &MCPServiceProxyManager, id: &str, name: &str) {
    let now = chrono::Utc::now().timestamp();
    mcp_server::Entity::insert(mcp_server::ActiveModel {
        id: Set(id.to_string()),
        name: Set(name.to_string()),
        config: Set(stdio_server_config_json()),
        tool_count: Set(None),
        cached_tools: Set(None),
        verification_status: Set(Some("success".to_string())),
        last_verification_error: Set(None),
        secret_names: Set(None),
        encrypted_secrets: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
    })
    .exec(&*manager.db)
    .await
    .expect("insert external mcp server");
}

fn ids(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[test]
fn disposition_separates_builtins_only_recreate_from_full_recreate() {
    // Builtin set changed, external set identical: reuse the external runtime.
    assert_eq!(
        decide_existing_proxy_disposition(
            &ids(&["playbook"]),
            &ids(&["ext-one"]),
            &ids(&["playbook", "browser"]),
            &ids(&["ext-one"]),
            false,
        ),
        ExistingProxyDisposition::RecreateBuiltinsOnly
    );
    // Nothing changed: keep the proxy.
    assert_eq!(
        decide_existing_proxy_disposition(
            &ids(&["playbook"]),
            &ids(&["ext-one"]),
            &ids(&["playbook"]),
            &ids(&["ext-one"]),
            false,
        ),
        ExistingProxyDisposition::Reuse
    );
    // External set changed: full recreate.
    assert_eq!(
        decide_existing_proxy_disposition(
            &ids(&["playbook"]),
            &ids(&["ext-one"]),
            &ids(&["playbook"]),
            &ids(&["ext-two"]),
            false,
        ),
        ExistingProxyDisposition::Recreate
    );
    assert_eq!(
        decide_existing_proxy_disposition(
            &ids(&["playbook"]),
            &ids(&["ext-one"]),
            &ids(&["browser"]),
            &ids(&["ext-two"]),
            false,
        ),
        ExistingProxyDisposition::Recreate
    );
    // Config load failure keeps the old truth table.
    assert_eq!(
        decide_existing_proxy_disposition(
            &ids(&["playbook"]),
            &ids(&["ext-one"]),
            &ids(&["playbook"]),
            &ids(&["ext-one"]),
            true,
        ),
        ExistingProxyDisposition::Reuse
    );
    assert_eq!(
        decide_existing_proxy_disposition(
            &ids(&["playbook"]),
            &ids(&["ext-one"]),
            &ids(&["browser"]),
            &ids(&["ext-one"]),
            true,
        ),
        ExistingProxyDisposition::Fail
    );
}

#[tokio::test]
async fn builtins_only_change_keeps_external_runtime_and_cached_tools() {
    let harness = create_test_harness().await;
    let manager = &harness.manager;
    let session_id = "reuse-builtin-only-ac1";
    insert_test_session(manager, session_id).await;
    insert_external_server(manager, "reuse-ext-ac1", "Reuse Ext Ac1").await;

    within(
        "create initial proxy",
        manager.create_proxy(
            session_id.to_string(),
            vec!["playbook".to_string()],
            vec!["reuse-ext-ac1".to_string()],
            None,
        ),
    )
    .await
    .expect("create proxy");
    within(
        "wait for proxy ready",
        manager.wait_until_proxy_ready(session_id, 20),
    )
    .await
    .expect("proxy ready");

    let old_proxy = manager.get_proxy(session_id).await.expect("proxy");
    let old_handles = old_proxy.reuse_handles();
    let old_playbook = old_proxy
        .builtin_server_arc("playbook")
        .expect("playbook builtin");
    let cached_before = {
        let stdio_tools: usize = old_handles
            .stdio_tool_cache
            .read()
            .await
            .values()
            .map(|tools| tools.len())
            .sum();
        let http_tools: usize = old_handles
            .http_tool_cache
            .read()
            .await
            .values()
            .map(|tools| tools.len())
            .sum();
        stdio_tools + http_tools
    };
    assert!(
        cached_before >= 1,
        "mock external server should expose its static tool"
    );

    within(
        "recreate with changed builtin set",
        manager.create_proxy(
            session_id.to_string(),
            vec!["playbook".to_string(), "browser".to_string()],
            vec!["reuse-ext-ac1".to_string()],
            None,
        ),
    )
    .await
    .expect("recreate proxy");

    let new_proxy = manager.get_proxy(session_id).await.expect("proxy");
    assert!(!Arc::ptr_eq(&old_proxy, &new_proxy), "proxy rebuilt");
    let new_handles = new_proxy.reuse_handles();
    assert!(
        Arc::ptr_eq(&old_handles.stdio_manager, &new_handles.stdio_manager),
        "stdio manager shared"
    );
    assert!(
        Arc::ptr_eq(&old_handles.http_manager, &new_handles.http_manager),
        "http manager shared"
    );
    assert!(
        Arc::ptr_eq(&old_handles.stdio_tool_cache, &new_handles.stdio_tool_cache),
        "stdio tool cache shared"
    );
    assert!(
        Arc::ptr_eq(&old_handles.http_tool_cache, &new_handles.http_tool_cache),
        "http tool cache shared"
    );
    let cached_after = {
        let stdio_tools: usize = new_handles
            .stdio_tool_cache
            .read()
            .await
            .values()
            .map(|tools| tools.len())
            .sum();
        let http_tools: usize = new_handles
            .http_tool_cache
            .read()
            .await
            .values()
            .map(|tools| tools.len())
            .sum();
        stdio_tools + http_tools
    };
    assert_eq!(
        cached_before, cached_after,
        "cached external tools survive without rediscovery"
    );
    let new_playbook = new_proxy
        .builtin_server_arc("playbook")
        .expect("playbook builtin");
    assert!(
        Arc::ptr_eq(&old_playbook, &new_playbook),
        "still-enabled builtin instance reused"
    );
    assert!(
        new_proxy.builtin_server_arc("browser").is_some(),
        "newly enabled builtin created"
    );
}

#[tokio::test]
async fn in_flight_discovery_write_is_visible_after_builtins_only_recreate() {
    let harness = create_test_harness().await;
    let manager = &harness.manager;
    let session_id = "reuse-inflight-ac2";
    insert_test_session(manager, session_id).await;
    insert_external_server(manager, "reuse-ext-ac2", "Reuse Ext Ac2").await;

    within(
        "create initial proxy",
        manager.create_proxy(
            session_id.to_string(),
            vec!["playbook".to_string()],
            vec!["reuse-ext-ac2".to_string()],
            None,
        ),
    )
    .await
    .expect("create proxy");
    within(
        "wait for proxy ready",
        manager.wait_until_proxy_ready(session_id, 20),
    )
    .await
    .expect("proxy ready");

    let old_proxy = manager.get_proxy(session_id).await.expect("proxy");
    let seed_tool = {
        let cache = old_proxy.reuse_handles().stdio_tool_cache;
        let cache = cache.read().await;
        cache
            .values()
            .next()
            .and_then(|tools| tools.first())
            .cloned()
            .expect("cached external tool to seed the in-flight write")
    };

    within(
        "recreate with changed builtin set",
        manager.create_proxy(
            session_id.to_string(),
            vec!["playbook".to_string(), "browser".to_string()],
            vec!["reuse-ext-ac2".to_string()],
            None,
        ),
    )
    .await
    .expect("recreate proxy");

    let new_proxy = manager.get_proxy(session_id).await.expect("proxy");

    // A discovery task that still holds the OLD proxy writes its result after
    // the new proxy is already published; the new proxy must observe it.
    let mut late_tool = seed_tool.clone();
    late_tool.name = "in-flight-late-tool".to_string();
    old_proxy
        .reuse_handles()
        .stdio_tool_cache
        .write()
        .await
        .insert("in-flight-server".to_string(), vec![late_tool]);

    let seen = new_proxy.reuse_handles().stdio_tool_cache;
    let seen = seen.read().await;
    let entry = seen
        .get("in-flight-server")
        .expect("in-flight discovery write visible on the new proxy");
    assert_eq!(entry[0].name, "in-flight-late-tool");
}

#[tokio::test]
async fn browser_server_instance_survives_builtins_only_recreate() {
    let harness = create_test_harness().await;
    let manager = &harness.manager;
    let session_id = "reuse-browser-ac3";
    insert_test_session(manager, session_id).await;
    insert_external_server(manager, "reuse-ext-ac3", "Reuse Ext Ac3").await;

    within(
        "create initial proxy",
        manager.create_proxy(
            session_id.to_string(),
            vec!["browser".to_string(), "playbook".to_string()],
            vec!["reuse-ext-ac3".to_string()],
            None,
        ),
    )
    .await
    .expect("create proxy");
    within(
        "wait for proxy ready",
        manager.wait_until_proxy_ready(session_id, 20),
    )
    .await
    .expect("proxy ready");

    let old_proxy = manager.get_proxy(session_id).await.expect("proxy");
    let old_browser = old_proxy
        .builtin_server_arc("browser")
        .expect("browser builtin");
    let old_handles = old_proxy.reuse_handles();

    within(
        "recreate with changed builtin set",
        manager.create_proxy(
            session_id.to_string(),
            vec!["browser".to_string(), "knowledge".to_string()],
            vec!["reuse-ext-ac3".to_string()],
            None,
        ),
    )
    .await
    .expect("recreate proxy");

    let new_proxy = manager.get_proxy(session_id).await.expect("proxy");
    let new_browser = new_proxy
        .builtin_server_arc("browser")
        .expect("browser builtin");
    let new_handles = new_proxy.reuse_handles();
    assert!(
        Arc::ptr_eq(&old_browser, &new_browser),
        "BrowserServer instance (and its in-memory session state) preserved"
    );
    assert!(Arc::ptr_eq(
        &old_handles.stdio_manager,
        &new_handles.stdio_manager
    ));
    assert!(Arc::ptr_eq(
        &old_handles.http_manager,
        &new_handles.http_manager
    ));
    assert!(
        new_proxy.builtin_server_arc("playbook").is_none(),
        "removed builtin dropped from the rebuilt proxy"
    );
}

#[tokio::test]
async fn external_change_still_recreates_fully() {
    let harness = create_test_harness().await;
    let manager = &harness.manager;
    let session_id = "reuse-ext-change-ac4";
    insert_test_session(manager, session_id).await;
    insert_external_server(manager, "reuse-ext-ac4-a", "Reuse Ext Ac4 A").await;
    insert_external_server(manager, "reuse-ext-ac4-b", "Reuse Ext Ac4 B").await;

    within(
        "create initial proxy",
        manager.create_proxy(
            session_id.to_string(),
            vec!["playbook".to_string()],
            vec!["reuse-ext-ac4-a".to_string()],
            None,
        ),
    )
    .await
    .expect("create proxy");
    within(
        "wait for proxy ready",
        manager.wait_until_proxy_ready(session_id, 20),
    )
    .await
    .expect("proxy ready");

    let old_proxy = manager.get_proxy(session_id).await.expect("proxy");
    let old_handles = old_proxy.reuse_handles();
    let old_playbook = old_proxy
        .builtin_server_arc("playbook")
        .expect("playbook builtin");

    within(
        "recreate with changed external server set",
        manager.create_proxy(
            session_id.to_string(),
            vec!["playbook".to_string()],
            vec!["reuse-ext-ac4-b".to_string()],
            None,
        ),
    )
    .await
    .expect("recreate proxy");

    let new_proxy = manager.get_proxy(session_id).await.expect("proxy");
    let new_handles = new_proxy.reuse_handles();
    assert!(
        !Arc::ptr_eq(&old_handles.stdio_manager, &new_handles.stdio_manager),
        "stdio manager rebuilt on external change"
    );
    assert!(
        !Arc::ptr_eq(&old_handles.http_manager, &new_handles.http_manager),
        "http manager rebuilt on external change"
    );
    assert!(
        !Arc::ptr_eq(&old_handles.stdio_tool_cache, &new_handles.stdio_tool_cache),
        "tool caches rebuilt on external change"
    );
    let new_playbook = new_proxy
        .builtin_server_arc("playbook")
        .expect("playbook builtin");
    assert!(
        !Arc::ptr_eq(&old_playbook, &new_playbook),
        "builtin instances rebuilt on external change"
    );
    let configured = new_proxy.configured_external_server_names().await;
    assert_eq!(
        configured.len(),
        1,
        "exactly one external server configured"
    );
    assert!(
        configured[0].ends_with("Ac4_B"),
        "new external server configured, got {:?}",
        configured
    );
}

#[derive(Default)]
struct StateRecordingDispatcher {
    events: std::sync::Mutex<Vec<AgentEvent>>,
}

impl StateRecordingDispatcher {
    fn ready_emits(&self, session_id: &str) -> usize {
        self.events
            .lock()
            .expect("event lock")
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    AgentEvent::SessionRuntimeStateUpdated {
                        session_id: id,
                        runtime_state,
                    } if id == session_id && runtime_state.proxy.ready
                )
            })
            .count()
    }
}

impl AgentEventDispatcher for StateRecordingDispatcher {
    fn emit_agent_event(&self, event: AgentEvent) -> Result<(), String> {
        self.events.lock().expect("event lock").push(event);
        Ok(())
    }

    fn emit_compact_state(
        &self,
        _event: crate::agent::llm::types::CompactStateEvent,
    ) -> Result<(), String> {
        Ok(())
    }

    fn emit_completion_cancel(
        &self,
        _request: crate::agent::llm::types::CompletionCancelRequest,
    ) -> Result<(), String> {
        Ok(())
    }
}

/// Gatekeeper G1.1: upgrading a lazy `ensure_builtin_proxy` session through
/// `create_proxy` with a changed builtin set and no external servers must
/// force-emit the ready runtime state (the lazy path stored ready with no
/// dispatcher, so nothing was ever emitted) so a remounted frontend leaves
/// Hydrating, and the explicit create_proxy result must not stay
/// builtin-only.
#[tokio::test]
async fn lazy_builtin_promotion_force_emits_ready_state_after_builtins_only_recreate() {
    let harness = create_test_harness().await;
    let manager = &harness.manager;
    let session_id = "reuse-promote-g11";
    insert_test_session(manager, session_id).await;

    let lazy_proxy = manager
        .ensure_builtin_proxy(session_id)
        .await
        .expect("lazy builtin proxy");
    assert!(lazy_proxy.is_builtin_only());

    // Request a builtin set that differs from the lazy one (the lazy path
    // resolves every builtin, so drop one), with no external servers: the
    // RecreateBuiltinsOnly promotion path.
    let mut requested = lazy_proxy.builtin_tool_ids();
    requested.retain(|id| id != "playbook");
    assert_ne!(
        requested,
        lazy_proxy.builtin_tool_ids(),
        "test must actually change the builtin set"
    );

    let dispatcher = Arc::new(StateRecordingDispatcher::default());
    let dispatcher_arg: Arc<dyn AgentEventDispatcher> = dispatcher.clone();
    within(
        "upgrade lazy proxy via create_proxy",
        manager.create_proxy(
            session_id.to_string(),
            requested,
            vec![],
            Some(dispatcher_arg),
        ),
    )
    .await
    .expect("create proxy");

    let new_proxy = manager.get_proxy(session_id).await.expect("proxy");
    assert!(
        !new_proxy.is_builtin_only(),
        "explicit create_proxy result is never builtin-only"
    );
    assert!(
        dispatcher.ready_emits(session_id) >= 1,
        "ready runtime state force-emitted after promotion"
    );
}
