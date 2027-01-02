//! #3859: Session API tier plumbing. A busy session's pending queue receives
//! wake callbacks (`WakePayload::resolved_tier` default `Immediate`) and
//! `POST /api/sessions/:id/messages` bodies (`SendMessageRequest.tier`,
//! default `Idle`) at the requested tier: `ClaimScope::Tier2Only` claims the
//! Tier 2 entries ahead of the waiting Tier 1 prompt.

use crate::common;
use std::collections::HashMap;
use std::sync::Arc;
use tauri_mcp_agent_lib::agent::state::ClaimScope;
use tauri_mcp_agent_lib::models::pending::PendingTier;
use tauri_mcp_agent_lib::repositories::{
    MessageRepository, PendingQueueRepository, SessionRepository, SessionStatus,
    SqliteMessageRepository, SqlitePendingQueueRepository, SqliteSessionRepository,
};
use tokio::sync::RwLock;

use super::harness::{
    build_agent_session, build_session_metadata, build_user_message_with_text, NoopDispatcher,
};

#[tokio::test]
async fn tier_plumbing_enqueues_wake_and_immediate_at_tier_two_ahead_of_tier_one() {
    let db = common::setup_test_db_with_migrations().await;
    let session_repo = SqliteSessionRepository::new(db.clone());
    let message_repo = SqliteMessageRepository::new(db.clone());
    let queue_repo = SqlitePendingQueueRepository::new(db.clone());

    tauri_mcp_agent_lib::set_message_repository(SqliteMessageRepository::new(db.clone()));
    tauri_mcp_agent_lib::set_pending_queue_repository(SqlitePendingQueueRepository::new(
        db.clone(),
    ));
    tauri_mcp_agent_lib::set_session_repository(session_repo.clone());

    let session_id = format!("tier-plumbing-{}", uuid::Uuid::new_v4());
    let mut metadata = build_session_metadata(&session_id);
    metadata.status = SessionStatus::Busy;
    session_repo
        .upsert_session(&metadata)
        .await
        .expect("session should be created");

    let active_sessions = Arc::new(RwLock::new(HashMap::new()));
    let mut session = build_agent_session(&session_id);
    session.metadata.status = SessionStatus::Busy;
    active_sessions
        .write()
        .await
        .insert(session_id.clone(), session);

    // 1. A Tier 1 prompt is already waiting: the existing convenience wrapper
    //    (what an omitted `tier` on POST /messages resolves to) stays Idle.
    let tier1 = build_user_message_with_text(&session_id, "tier1-msg", 1_000, "later please");
    tauri_mcp_agent_lib::services::MessageService::inject_messages_to_session(
        &active_sessions,
        &NoopDispatcher,
        &session_id,
        vec![tier1],
        false,
    )
    .await
    .expect("tier 1 inject should succeed");

    // 2. A wake callback with an empty body resolves to Tier 2
    //    (`WakePayload::resolved_tier` → `unwrap_or(Immediate)`).
    let wake_tier: Option<PendingTier> =
        serde_json::from_str::<Option<PendingTier>>("null").unwrap();
    let wake_msg =
        build_user_message_with_text(&session_id, "wake-msg", 2_000, "[wake callback] done");
    tauri_mcp_agent_lib::services::MessageService::inject_messages_to_session_with_tier(
        &active_sessions,
        &NoopDispatcher,
        &session_id,
        vec![wake_msg],
        false,
        wake_tier.unwrap_or(PendingTier::Immediate),
    )
    .await
    .expect("wake inject should succeed");

    // 3. An explicit `{"tier": "immediate"}` body resolves to Tier 2 as well.
    let immediate_tier: Option<PendingTier> = serde_json::from_str("\"immediate\"").unwrap();
    let immediate_msg = build_user_message_with_text(&session_id, "imm-msg", 3_000, "now please");
    tauri_mcp_agent_lib::services::MessageService::inject_messages_to_session_with_tier(
        &active_sessions,
        &NoopDispatcher,
        &session_id,
        vec![immediate_msg],
        false,
        immediate_tier.unwrap_or(PendingTier::Idle),
    )
    .await
    .expect("immediate inject should succeed");

    // In-memory pending queue carries the right tiers.
    let pending = tauri_mcp_agent_lib::agent::pending_queue::list_pending_messages(
        &active_sessions,
        &session_id,
    )
    .await
    .expect("list pending");
    let tier_of = |id: &str| {
        pending
            .iter()
            .find(|entry| entry.message.id == id)
            .map(|entry| entry.tier)
    };
    assert_eq!(tier_of("tier1-msg"), Some(PendingTier::Idle));
    assert_eq!(tier_of("wake-msg"), Some(PendingTier::Immediate));
    assert_eq!(tier_of("imm-msg"), Some(PendingTier::Immediate));

    // The durable index agrees (`pending_queue.tier`: 1 = idle, 2 = immediate).
    let index = queue_repo
        .list_by_session(&session_id)
        .await
        .expect("index list");
    for entry in &index {
        let expected = if entry.message_id == "tier1-msg" {
            PendingTier::Idle
        } else {
            PendingTier::Immediate
        };
        assert_eq!(entry.tier, expected, "index tier for {}", entry.message_id);
    }

    // A Tier 2 claim skips the waiting Tier 1 prompt entirely: both Tier 2
    // prompts drain in FIFO tier order and merge into one turn-start message
    // (the #3804 batch semantics), led by the wake callback.
    let claimed = tauri_mcp_agent_lib::agent::pending_queue::claim_all_pending_messages(
        &active_sessions,
        &NoopDispatcher,
        &session_id,
        ClaimScope::Tier2Only,
    )
    .await
    .expect("tier 2 claim should succeed");
    assert_eq!(claimed.len(), 1, "both Tier 2 prompts merge into one turn");
    assert_eq!(claimed[0].id, "wake-msg");
    let merged_text = match &claimed[0].content[0] {
        tauri_mcp_agent_lib::mcp::types::MCPContent::Text { text } => text.as_str(),
        _ => panic!("expected merged text content"),
    };
    assert_eq!(
        merged_text, "[wake callback] done\n\n---\n\nnow please",
        "Tier 2 prompts merge FIFO within the tier"
    );

    // The Tier 1 prompt survived the Tier 2 claim.
    let remaining = tauri_mcp_agent_lib::agent::pending_queue::list_pending_messages(
        &active_sessions,
        &session_id,
    )
    .await
    .expect("list pending after claim");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].message.id, "tier1-msg");
    assert_eq!(remaining[0].tier, PendingTier::Idle);

    // No Tier 2 work is left.
    let claimed_again = tauri_mcp_agent_lib::agent::pending_queue::claim_all_pending_messages(
        &active_sessions,
        &NoopDispatcher,
        &session_id,
        ClaimScope::Tier2Only,
    )
    .await
    .expect("second tier 2 claim should succeed");
    assert!(claimed_again.is_empty(), "tier 2 queue is drained");

    // The finish continuation (ClaimScope::All) then takes the Tier 1 prompt.
    let claimed_all = tauri_mcp_agent_lib::agent::pending_queue::claim_all_pending_messages(
        &active_sessions,
        &NoopDispatcher,
        &session_id,
        ClaimScope::All,
    )
    .await
    .expect("claim all should succeed");
    assert_eq!(claimed_all.len(), 1);
    assert_eq!(claimed_all[0].id, "tier1-msg");

    let final_pending = tauri_mcp_agent_lib::agent::pending_queue::list_pending_messages(
        &active_sessions,
        &session_id,
    )
    .await
    .expect("list pending after claim all");
    assert!(final_pending.is_empty());

    // Durable index: only the merge target and nothing else survives the
    // Tier 2 claim; the Tier 1 row survives until its own claim.
    let index_after = queue_repo
        .list_by_session(&session_id)
        .await
        .expect("index list after claims");
    assert!(index_after.is_empty(), "index drained: {index_after:?}");

    // The absorbed Tier 2 prompt was deleted; the merge target and the Tier 1
    // message remain durable.
    let db_messages = message_repo
        .get_by_ids(vec![
            "wake-msg".to_string(),
            "imm-msg".to_string(),
            "tier1-msg".to_string(),
        ])
        .await
        .expect("db lookup");
    let ids: Vec<String> = db_messages.iter().map(|m| m.id.clone()).collect();
    assert!(ids.contains(&"wake-msg".to_string()), "merge target kept");
    assert!(ids.contains(&"tier1-msg".to_string()), "tier 1 kept");
    assert!(
        !ids.contains(&"imm-msg".to_string()),
        "absorbed Tier 2 message deleted, got {ids:?}"
    );
}
