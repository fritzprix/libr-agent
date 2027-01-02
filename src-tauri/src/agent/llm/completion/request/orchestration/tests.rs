use super::{commit_turn_state_after_dispatch_gate, validate_session_status, StatusCheckOutcome};
use crate::agent::llm::types::{AgentRuntimeError, AgentRuntimeErrorType};
use crate::agent::state::{build_test_session, AgentSession};
use crate::models::chat::Message;
use crate::repositories::SessionStatus;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::RwLock;

fn active_with(session: AgentSession) -> Arc<RwLock<HashMap<String, AgentSession>>> {
    let mut map = HashMap::new();
    map.insert(session.metadata.id.clone(), session);
    Arc::new(RwLock::new(map))
}

/// The epoch state the provider cached on turn N-1: a frozen block on
/// `user-n` and a `planning` baseline, so a blocked-path assertion on
/// "unchanged" state is a real one.
fn stored_epoch_state() -> crate::agent::llm::SessionContextEpochState {
    crate::agent::llm::SessionContextEpochState {
        compact_record_id: None,
        sections: std::collections::BTreeMap::from([(
            "planning".to_string(),
            "CACHED-TURN-N-1".to_string(),
        )]),
        blocks: vec![crate::agent::llm::SessionContextBlock {
            id: "openai-session-context-user-n-0".to_string(),
            anchor_message_id: "user-n".to_string(),
            after_anchor: false,
            text: "<session-context>CACHED-BLOCK</session-context>".to_string(),
        }],
    }
}

async fn stored_session() -> Arc<RwLock<HashMap<String, AgentSession>>> {
    let session = build_test_session("ac1-session");
    *session.session_context_epoch.write().await = Some(stored_epoch_state());
    active_with(session)
}

fn turn_n_messages() -> Vec<Message> {
    let mut message = Message::new_user_message(
        "ac1-session".to_string(),
        "turn N question".to_string(),
        None,
        None,
    );
    message.id = "user-n".to_string();
    vec![message]
}

/// The real layout pass for turn N: the `planning` section changed, so
/// `next_state` is the epoch state a committed turn would persist over
/// the cached turn N-1 state (one frozen block plus one new delta block).
fn turn_n_layout_outcome() -> crate::agent::llm::SessionContextLayoutOutcome {
    let input = crate::agent::llm::SessionContextLayoutInput {
        sections: crate::agent::llm::SessionContextSections {
            context_providers: Some(crate::agent::llm::SessionContextSection {
                key: "planning".to_string(),
                text: "TURN-N-SESSION-CONTEXT".to_string(),
            }),
            ..Default::default()
        },
        compact_record_id: None,
        epoch: Some(stored_epoch_state()),
    };
    let (_layout, outcome) = crate::agent::llm::build_request_layout_with_epoch_state(
        "openai",
        "ac1-session",
        Some("stable system prompt".to_string()),
        input,
        turn_n_messages(),
    );
    outcome
}

/// #3300 AC1 / #3384 acceptance 11: a turn blocked by the preflight token
/// gate (compaction triggered) must not mutate the stored epoch state —
/// the provider never cached that turn's context. Runs the real
/// commit-after-gate production function with the real turn-N layout
/// outcome and the real gate error shape (`token_limit.rs` returns
/// `COMPACTION_TRIGGERED_OK` when preflight compaction was queued).
#[tokio::test]
async fn preflight_blocked_turn_does_not_mutate_the_stored_epoch_state() {
    let active = stored_session().await;
    let outcome = turn_n_layout_outcome();
    assert_ne!(
        outcome.next_state,
        stored_epoch_state(),
        "the turn-N layout must propose an epoch state different from the stored one"
    );

    let blocked = AgentRuntimeError::new(
        AgentRuntimeErrorType::AiServiceError,
        "Compaction triggered",
    )
    .with_code("COMPACTION_TRIGGERED_OK");

    let committed =
        commit_turn_state_after_dispatch_gate(&active, "ac1-session", &outcome, Err(blocked))
            .await
            .expect("a blocked turn is an expected early return, not an error");
    assert!(
        committed.is_none(),
        "a blocked turn commits nothing for dispatch"
    );

    let active = active.read().await;
    let session = active.get("ac1-session").expect("session");
    assert_eq!(
        session.session_context_epoch.read().await.clone(),
        Some(stored_epoch_state()),
        "preflight-blocked turn must not mutate the stored epoch state"
    );
}

/// Control: the same stored state through a passing gate commits the turn
/// and advances the epoch state to the layout outcome — the commit
/// function is not a no-op.
#[tokio::test]
async fn committed_turn_persists_the_layout_epoch_state() {
    let active = stored_session().await;
    let outcome = turn_n_layout_outcome();
    let messages = turn_n_messages();
    let expected_id = messages[0].id.clone();

    let committed =
        commit_turn_state_after_dispatch_gate(&active, "ac1-session", &outcome, Ok(messages))
            .await
            .expect("gate Ok")
            .expect("gate Ok commits the messages for dispatch");
    assert_eq!(committed.len(), 1);
    assert_eq!(committed[0].id, expected_id);

    let active = active.read().await;
    let session = active.get("ac1-session").expect("session");
    assert_eq!(
        session.session_context_epoch.read().await.clone(),
        Some(outcome.next_state.clone()),
        "the committed turn persists the layout's epoch state"
    );
}

/// #3342: the per-run max-output-tokens override must reach the config
/// snapshot that `CompletionRequest.max_tokens` is built from
/// (`snapshot.agent_config.max_tokens`), without touching the assistant row.
#[tokio::test]
async fn session_max_output_tokens_override_reaches_the_request_config() {
    let _guard = crate::state::lock_test_global_state().await;
    use crate::repositories::assistant_repository::AssistantRepository;
    use sea_orm_migration::MigratorTrait;
    crate::lifecycle::database::register_sqlite_vec();
    let db = sea_orm::Database::connect("sqlite::memory:")
        .await
        .expect("memory db");
    crate::migration::Migrator::up(&db, None)
        .await
        .expect("migrations");
    crate::state::set_assistant_repository(
        crate::repositories::assistant_repository::SqliteAssistantRepository::new(db),
    );
    crate::state::get_assistant_repository()
        .create_assistant(
            "llm-limits-assistant".to_string(),
            "limits".to_string(),
            serde_json::json!({ "systemPrompt": "test", "maxTokens": 8192 }).to_string(),
        )
        .await
        .unwrap();

    let active_with_override = |override_tokens: Option<u32>| {
        let mut session = build_test_session("llm-limits-session");
        session.metadata.assistant_id = Some("llm-limits-assistant".to_string());
        session.max_output_tokens_override = override_tokens;
        active_with(session)
    };

    let without = super::snapshot_session(&active_with_override(None), "llm-limits-session")
        .await
        .expect("snapshot without override");
    assert_eq!(without.agent_config.max_tokens, Some(8192));

    let with = super::snapshot_session(&active_with_override(Some(32_000)), "llm-limits-session")
        .await
        .expect("snapshot with override");
    assert_eq!(
        with.agent_config.max_tokens,
        Some(32_000),
        "the override must replace the assistant's max_tokens in the request config"
    );

    // The assistant row is the SSOT and stays untouched: a fresh snapshot
    // without the override still reads the stored value.
    let after = super::snapshot_session(&active_with_override(None), "llm-limits-session")
        .await
        .expect("snapshot after override");
    assert_eq!(after.agent_config.max_tokens, Some(8192));
}

/// #3354: a cancel that lands between "status is Busy" and the LLM request
/// must report `Cancelled` so `request_llm_completion` ends quietly instead
/// of returning an `INVALID_SESSION_STATUS` error that settles the session
/// as `Error` and shows an error banner for a normal cancel.
#[tokio::test]
async fn validate_status_reports_cancelled_for_paused_session() {
    let mut session = build_test_session("s3354-paused");
    session.metadata.status = SessionStatus::Paused;

    let outcome = validate_session_status(&active_with(session), "s3354-paused")
        .await
        .expect("a paused session is an outcome, not an error");
    assert_eq!(outcome, StatusCheckOutcome::Cancelled);
}

#[tokio::test]
async fn validate_status_reports_cancelled_for_busy_session_with_cancel_pending() {
    let session = build_test_session("s3354-pending");
    session.cancel_pending.store(true, Ordering::SeqCst);

    let outcome = validate_session_status(&active_with(session), "s3354-pending")
        .await
        .expect("cancel_pending is an outcome, not an error");
    assert_eq!(outcome, StatusCheckOutcome::Cancelled);
}

#[tokio::test]
async fn validate_status_reports_cancelled_for_busy_session_with_cancelled_token() {
    let session = build_test_session("s3354-token");
    session.cancellation_token.cancel();

    let outcome = validate_session_status(&active_with(session), "s3354-token")
        .await
        .expect("a cancelled token is an outcome, not an error");
    assert_eq!(outcome, StatusCheckOutcome::Cancelled);
}

/// After `/clear` the session is `Idle` with a cancelled token: the cancel
/// signals are checked before the "status is not Busy" error, so this ends
/// quietly instead of erroring.
#[tokio::test]
async fn validate_status_reports_cancelled_for_idle_session_with_cancelled_token() {
    let mut session = build_test_session("s3354-cleared");
    session.metadata.status = SessionStatus::Idle;
    session.cancellation_token.cancel();

    let outcome = validate_session_status(&active_with(session), "s3354-cleared")
        .await
        .expect("a cancelled token is an outcome even when Idle, not an error");
    assert_eq!(outcome, StatusCheckOutcome::Cancelled);
}

#[tokio::test]
async fn validate_status_rejects_idle_session_without_cancel_signal() {
    let mut session = build_test_session("s3354-idle");
    session.metadata.status = SessionStatus::Idle;

    let error = validate_session_status(&active_with(session), "s3354-idle")
        .await
        .expect_err("an Idle session without a cancel signal is a real error");
    assert_eq!(
        error
            .details
            .as_ref()
            .and_then(|details| details.error_code.as_deref()),
        Some("INVALID_SESSION_STATUS")
    );
    assert_eq!(
        error.display_message,
        "Cannot request LLM completion: session status is Idle"
    );
}

#[tokio::test]
async fn validate_status_rejects_missing_session() {
    let active = active_with(build_test_session("s3354-present"));

    let error = validate_session_status(&active, "s3354-absent")
        .await
        .expect_err("a missing session is a real error");
    assert_eq!(
        error
            .details
            .as_ref()
            .and_then(|details| details.error_code.as_deref()),
        Some("SESSION_NOT_FOUND")
    );
}

/// #3546: a crash-recovery tombstone must reach the model and keep the
/// orphaned tool call paired, while the transient recovery note stays
/// hidden. Runs the real `snapshot_session`, the real
/// `normalize_request_messages` (merge + `remove_incomplete_tool_chains`)
/// and the real request layout, so the assertion is on the request the
/// provider would receive: it must not end on an empty assistant turn.
#[tokio::test]
async fn a_crash_tombstone_reaches_the_request_and_keeps_the_chain_paired() {
    use crate::agent::types::{ToolCall, ToolCallFunction};
    use crate::models::chat::MessageSource;
    use crate::repositories::assistant_repository::AssistantRepository;
    use sea_orm_migration::MigratorTrait;

    let _guard = crate::state::lock_test_global_state().await;
    crate::lifecycle::database::register_sqlite_vec();
    let db = sea_orm::Database::connect("sqlite::memory:")
        .await
        .expect("memory db");
    crate::migration::Migrator::up(&db, None)
        .await
        .expect("migrations");
    crate::state::set_assistant_repository(
        crate::repositories::assistant_repository::SqliteAssistantRepository::new(db),
    );
    crate::state::get_assistant_repository()
        .create_assistant(
            "recovery-assistant".to_string(),
            "recovery".to_string(),
            serde_json::json!({ "systemPrompt": "test" }).to_string(),
        )
        .await
        .unwrap();

    let mut user =
        Message::new_user_message("s3546".to_string(), "run the build".to_string(), None, None);
    user.id = "user-1".to_string();

    let mut assistant_turn =
        Message::new_user_message("s3546".to_string(), String::new(), None, None);
    assistant_turn.id = "assistant-1".to_string();
    assistant_turn.role = "assistant".to_string();
    assistant_turn.tool_calls = Some(vec![ToolCall {
        id: "call-1".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "workspace__runPowerShell".to_string(),
            arguments: "{}".to_string(),
        },
    }]);

    let mut tombstone = Message::new_user_message(
        "s3546".to_string(),
        "[system] Tool call did not complete (session recovered after crash.).".to_string(),
        Some(MessageSource::Recovery),
        None,
    );
    tombstone.id = "tombstone".to_string();
    tombstone.role = "tool".to_string();
    tombstone.tool_call_id = Some("call-1".to_string());

    let mut note = Message::new_user_message(
        "s3546".to_string(),
        "Session recovered after a crash.".to_string(),
        Some(MessageSource::Recovery),
        None,
    );
    note.id = "recovery-note".to_string();

    let mut session = build_test_session("s3546");
    session.metadata.assistant_id = Some("recovery-assistant".to_string());
    *session.messages.write().await = vec![user, assistant_turn, tombstone, note];

    let snapshot = super::snapshot_session(&active_with(session), "s3546")
        .await
        .expect("the snapshot reads the stored history");
    let snapshot_ids: Vec<&str> = snapshot
        .messages
        .iter()
        .map(|message| message.id.as_str())
        .collect();
    assert_eq!(
        snapshot_ids,
        vec!["user-1", "assistant-1", "tombstone"],
        "the tombstone stays in the snapshot and the transient note does not"
    );

    let layout = crate::agent::llm::build_request_layout(
        "openai",
        "s3546",
        None,
        None,
        crate::agent::llm::completion::request::formatting::normalize_request_messages(
            snapshot.messages,
        ),
    );
    let request_ids: Vec<&str> = layout
        .messages
        .iter()
        .map(|message| message.id.as_str())
        .collect();
    assert!(
        request_ids.contains(&"tombstone"),
        "the request must carry the tombstone, got {request_ids:?}"
    );
    assert!(
        !request_ids.contains(&"recovery-note"),
        "the transient recovery note must stay out of the request"
    );

    let last = layout.messages.last().expect("a non-empty request");
    assert_eq!(
        (last.id.as_str(), last.role.as_str()),
        ("tombstone", "tool"),
        "the request ends on the tool result that closes the chain, not on an empty assistant turn"
    );

    let assistant = layout
        .messages
        .iter()
        .find(|message| message.id == "assistant-1")
        .expect("the assistant turn survives");
    assert_eq!(
        assistant.tool_calls.as_ref().map(|calls| calls.len()),
        Some(1),
        "the assistant turn keeps its tool call, now paired with the tombstone"
    );
}

// ---- #3792: frozen tool array in compaction mode ----

use super::resolve_request_tools;
use crate::agent::lifecycle::creation::test_support::init_isolated_test_env;
use crate::agent::llm::prompt::CachedPromptSnapshot;
use crate::mcp::schema::JSONSchema;
use crate::mcp::types::MCPTool;

fn tool_named(name: &str) -> MCPTool {
    MCPTool {
        name: name.to_string(),
        title: None,
        description: "test tool".to_string(),
        input_schema: JSONSchema::null(),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn snapshot_with_tools(tools: Option<Vec<MCPTool>>) -> CachedPromptSnapshot {
    CachedPromptSnapshot {
        source_key: "test-key".to_string(),
        stable_prefix: "test-prefix".to_string(),
        cacheable_context: None,
        tools,
    }
}

fn tool_names(tools: &Option<Vec<MCPTool>>) -> Vec<String> {
    tools
        .as_ref()
        .map(|list| list.iter().map(|tool| tool.name.clone()).collect())
        .unwrap_or_default()
}

/// #3792: compaction mode reuses the frozen tool array byte-for-byte. The
/// live collection would be empty (no proxy), so a non-empty result is proof
/// of the reuse, not of the collection.
#[tokio::test]
async fn frozen_tools_are_reused_instead_of_collected_live() {
    let _lock = crate::state::lock_test_global_state().await;
    let env = init_isolated_test_env().await;

    let mut session = build_test_session("frozen-tools-reuse");
    *session.cached_stable_prompt.write().await =
        Some(snapshot_with_tools(Some(vec![tool_named("frozen-tool")])));
    let active = active_with(session);

    let tools = resolve_request_tools(&active, &env.proxy_manager, "frozen-tools-reuse", true)
        .await
        .expect("a frozen tool array");
    assert_eq!(
        tool_names(&Some(tools)),
        vec!["frozen-tool".to_string()],
        "the frozen array must be reused; the empty live collection would differ"
    );
}

/// #3792: the first frozen request populates the snapshot from the live
/// collection so later requests reuse exactly that array.
#[tokio::test]
async fn the_first_frozen_request_populates_the_snapshot_tools() {
    let _lock = crate::state::lock_test_global_state().await;
    let env = init_isolated_test_env().await;

    let mut session = build_test_session("frozen-tools-populate");
    *session.cached_stable_prompt.write().await = Some(snapshot_with_tools(None));
    let active = active_with(session);

    let live = resolve_request_tools(&active, &env.proxy_manager, "frozen-tools-populate", true)
        .await
        .expect("the live collection succeeds without a proxy");
    let stored = active
        .read()
        .await
        .get("frozen-tools-populate")
        .expect("session")
        .cached_stable_prompt
        .read()
        .await
        .clone()
        .expect("snapshot");
    assert!(
        stored.tools.is_some(),
        "the collected array is stored for the next frozen request"
    );
    assert_eq!(
        tool_names(&stored.tools),
        tool_names(&Some(live)),
        "the snapshot must hold exactly the tools that were collected"
    );
}

/// #3792: window mode always collects live and leaves the snapshot's `tools`
/// untouched.
#[tokio::test]
async fn window_mode_collects_live_and_leaves_the_snapshot_untouched() {
    let _lock = crate::state::lock_test_global_state().await;
    let env = init_isolated_test_env().await;

    let mut session = build_test_session("window-tools");
    *session.cached_stable_prompt.write().await =
        Some(snapshot_with_tools(Some(vec![tool_named("frozen-tool")])));
    let active = active_with(session);

    let tools = resolve_request_tools(&active, &env.proxy_manager, "window-tools", false)
        .await
        .expect("the live collection succeeds without a proxy");
    assert_eq!(
        tool_names(&Some(tools)),
        Vec::<String>::new(),
        "window mode must collect live (no proxy → empty), not reuse the frozen array"
    );
    let stored = active
        .read()
        .await
        .get("window-tools")
        .expect("session")
        .cached_stable_prompt
        .read()
        .await
        .clone()
        .expect("snapshot");
    assert_eq!(
        tool_names(&stored.tools),
        vec!["frozen-tool".to_string()],
        "window mode must not write to the snapshot's tools"
    );
}
