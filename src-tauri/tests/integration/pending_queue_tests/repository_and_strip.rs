use crate::common;
use tauri_mcp_agent_lib::mcp::types::MCPContent;
use tauri_mcp_agent_lib::models::pending::PendingTier;
use tauri_mcp_agent_lib::repositories::{
    MessageRepository, PendingQueueRepository, SessionRepository, SqliteMessageRepository,
    SqlitePendingQueueRepository, SqliteSessionRepository,
};

use super::harness::{build_session_metadata, build_user_message, build_user_message_with_text};

#[tokio::test]
async fn pending_queue_repository_orders_fifo_and_supports_selective_remove() {
    let db = common::setup_test_db_with_migrations().await;
    let session_repo = SqliteSessionRepository::new(db.clone());
    let message_repo = SqliteMessageRepository::new(db.clone());
    let queue_repo = SqlitePendingQueueRepository::new(db);
    let session_id = format!("pending-queue-{}", uuid::Uuid::new_v4());

    session_repo
        .upsert_session(&build_session_metadata(&session_id))
        .await
        .expect("session should be created");

    let msg_a = build_user_message(&session_id, "msg-a", 1_000);
    let msg_b = build_user_message(&session_id, "msg-b", 2_000);
    let msg_c = build_user_message(&session_id, "msg-c", 3_000);

    for msg in [&msg_a, &msg_b, &msg_c] {
        message_repo
            .insert(msg)
            .await
            .expect("message should persist");
        queue_repo
            .enqueue(&session_id, &msg.id, msg.created_at)
            .await
            .expect("queue entry should persist");
    }

    let listed = queue_repo
        .list_by_session(&session_id)
        .await
        .expect("list should succeed");
    assert_eq!(
        listed
            .iter()
            .map(|entry| entry.message_id.as_str())
            .collect::<Vec<_>>(),
        vec!["msg-a", "msg-b", "msg-c"]
    );
    assert!(listed[0].queue_seq < listed[1].queue_seq);
    assert!(listed[1].queue_seq < listed[2].queue_seq);

    // Same created_at must still keep enqueue order via queue_seq.
    let msg_d = build_user_message(&session_id, "zzz-later-id", 1_000);
    let msg_e = build_user_message(&session_id, "aaa-earlier-id", 1_000);
    for msg in [&msg_d, &msg_e] {
        message_repo
            .insert(msg)
            .await
            .expect("message should persist");
        queue_repo
            .enqueue(&session_id, &msg.id, msg.created_at)
            .await
            .expect("queue entry should persist");
    }
    let with_same_ts = queue_repo
        .list_by_session(&session_id)
        .await
        .expect("list should succeed");
    let same_ts_tail: Vec<&str> = with_same_ts
        .iter()
        .rev()
        .take(2)
        .rev()
        .map(|e| e.message_id.as_str())
        .collect();
    assert_eq!(same_ts_tail, vec!["zzz-later-id", "aaa-earlier-id"]);

    queue_repo
        .remove("msg-b")
        .await
        .expect("selective cancel should succeed");

    let after_remove = queue_repo
        .list_by_session(&session_id)
        .await
        .expect("list after remove should succeed");
    assert!(!after_remove.iter().any(|entry| entry.message_id == "msg-b"));

    // FK cascade: deleting a message drops its pending_queue row.
    message_repo
        .delete_by_id("msg-a")
        .await
        .expect("message delete should succeed");
    let after_fk = queue_repo
        .list_by_session(&session_id)
        .await
        .expect("list after FK cascade");
    assert!(
        !after_fk.iter().any(|entry| entry.message_id == "msg-a"),
        "pending_queue row should cascade-delete with message"
    );

    let removed_ids = queue_repo
        .remove_all_for_session(&session_id)
        .await
        .expect("discard all should succeed");
    assert!(!removed_ids.is_empty());

    let empty = queue_repo
        .list_by_session(&session_id)
        .await
        .expect("list after discard should succeed");
    assert!(empty.is_empty());
}

/// Regression: Session API + Docker queues the initial prompt while status is
/// Provisioning. After provisioning, drain promotes that prompt via
/// `start_workflow` into the active transcript. The durable `pending_queue`
/// index row must be cleared (message body kept). Otherwise
/// `terminate` → `discard_all_pending_messages` deletes the first user message,
/// so Harbor/API sessions lose the first bubble while host/GUI sessions keep it.
#[tokio::test]
async fn promoted_pending_prompt_survives_terminate_discard_after_index_clear() {
    let db = common::setup_test_db_with_migrations().await;
    let session_repo = SqliteSessionRepository::new(db.clone());
    let message_repo = SqliteMessageRepository::new(db.clone());
    let queue_repo = SqlitePendingQueueRepository::new(db);
    let session_id = format!("promote-pending-{}", uuid::Uuid::new_v4());
    let message_id = "api-first-user";

    session_repo
        .upsert_session(&build_session_metadata(&session_id))
        .await
        .expect("session should be created");

    let message = build_user_message(&session_id, message_id, 1_000);
    message_repo
        .insert(&message)
        .await
        .expect("queued user message should persist");
    queue_repo
        .enqueue(&session_id, message_id, 1_000)
        .await
        .expect("pending index should enqueue");

    // Simulate docker drain_and_start: clear index only, keep message body.
    queue_repo
        .remove(message_id)
        .await
        .expect("promoted prompt must leave pending_queue");

    let index_after_promote = queue_repo
        .list_by_session(&session_id)
        .await
        .expect("list after promote");
    assert!(
        index_after_promote.is_empty(),
        "promoted prompt must not remain indexed as waiting"
    );

    // Simulate terminate discard: remove_all + delete indexed message ids.
    let discarded_ids = queue_repo
        .remove_all_for_session(&session_id)
        .await
        .expect("discard index should succeed");
    for id in &discarded_ids {
        message_repo
            .delete_by_id(id)
            .await
            .expect("discard deletes only still-indexed waiting prompts");
    }

    let surviving = message_repo
        .get_by_ids(vec![message_id.to_string()])
        .await
        .expect("lookup after terminate discard");
    assert_eq!(
        surviving.len(),
        1,
        "first API user message must survive terminate after docker promote"
    );
    assert_eq!(surviving[0].id, message_id);
}

#[tokio::test]
async fn stale_pending_index_after_promote_lets_terminate_delete_first_user_message() {
    let db = common::setup_test_db_with_migrations().await;
    let session_repo = SqliteSessionRepository::new(db.clone());
    let message_repo = SqliteMessageRepository::new(db.clone());
    let queue_repo = SqlitePendingQueueRepository::new(db);
    let session_id = format!("stale-pending-{}", uuid::Uuid::new_v4());
    let message_id = "api-first-user-stale";

    session_repo
        .upsert_session(&build_session_metadata(&session_id))
        .await
        .expect("session should be created");

    let message = build_user_message(&session_id, message_id, 1_000);
    message_repo
        .insert(&message)
        .await
        .expect("queued user message should persist");
    queue_repo
        .enqueue(&session_id, message_id, 1_000)
        .await
        .expect("pending index should enqueue");

    // Bug shape: prompt was promoted to the active transcript but index remained.
    let discarded_ids = queue_repo
        .remove_all_for_session(&session_id)
        .await
        .expect("discard index should succeed");
    assert_eq!(discarded_ids, vec![message_id.to_string()]);
    for id in &discarded_ids {
        message_repo
            .delete_by_id(id)
            .await
            .expect("stale index causes delete of active first user message");
    }

    let surviving = message_repo
        .get_by_ids(vec![message_id.to_string()])
        .await
        .expect("lookup after buggy terminate discard");
    assert!(
        surviving.is_empty(),
        "documents pre-fix failure: stale pending_queue index deletes first user message"
    );
}

#[tokio::test]
async fn strip_pending_queue_protects_active_stack_and_purges_stale_index() {
    let db = common::setup_test_db_with_migrations().await;
    let session_repo = SqliteSessionRepository::new(db.clone());
    let message_repo = SqliteMessageRepository::new(db.clone());
    let queue_repo = SqlitePendingQueueRepository::new(db.clone());

    tauri_mcp_agent_lib::set_message_repository(SqliteMessageRepository::new(db.clone()));
    tauri_mcp_agent_lib::set_pending_queue_repository(SqlitePendingQueueRepository::new(
        db.clone(),
    ));

    let session_id = format!("protect-stack-{}", uuid::Uuid::new_v4());
    session_repo
        .upsert_session(&build_session_metadata(&session_id))
        .await
        .expect("session should be created");

    let promoted =
        build_user_message_with_text(&session_id, "msg-promoted", 1_000, "already active");
    let waiting = build_user_message_with_text(&session_id, "msg-waiting", 2_000, "still queued");

    message_repo
        .insert(&promoted)
        .await
        .expect("promoted message should persist");
    message_repo
        .insert(&waiting)
        .await
        .expect("waiting message should persist");
    queue_repo
        .enqueue(&session_id, &promoted.id, promoted.created_at)
        .await
        .expect("stale linger index for promoted");
    queue_repo
        .enqueue(&session_id, &waiting.id, waiting.created_at)
        .await
        .expect("true waiter index");

    let mut slice = message_repo
        .get_recent_slice(&session_id, 40)
        .await
        .expect("recent slice should load");

    let mut protect_ids = std::collections::HashSet::new();
    protect_ids.insert(promoted.id.clone());

    let waiting_entries =
        tauri_mcp_agent_lib::agent::pending_queue::strip_pending_queue_messages_with_protect(
            &session_id,
            &mut slice.items,
            &protect_ids,
        )
        .await
        .expect("strip with protect should succeed");
    let waiting_ids: Vec<String> = waiting_entries
        .into_iter()
        .map(|entry| entry.message_id)
        .collect();

    assert_eq!(waiting_ids, vec!["msg-waiting".to_string()]);
    let filtered_ids: Vec<&str> = slice.items.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        filtered_ids,
        vec!["msg-promoted"],
        "active-stack / promoted message must remain on transcript"
    );

    let queue_after = queue_repo
        .list_by_session(&session_id)
        .await
        .expect("pending queue after stale purge");
    assert_eq!(
        queue_after
            .iter()
            .map(|e| e.message_id.as_str())
            .collect::<Vec<_>>(),
        vec!["msg-waiting"],
        "stale linger row for promoted message must be purged"
    );
}

#[tokio::test]
async fn strip_pending_queue_keeps_answered_promoted_prompt_and_purges_index() {
    let db = common::setup_test_db_with_migrations().await;
    let session_repo = SqliteSessionRepository::new(db.clone());
    let message_repo = SqliteMessageRepository::new(db.clone());
    let queue_repo = SqlitePendingQueueRepository::new(db.clone());

    tauri_mcp_agent_lib::set_message_repository(SqliteMessageRepository::new(db.clone()));
    tauri_mcp_agent_lib::set_pending_queue_repository(SqlitePendingQueueRepository::new(
        db.clone(),
    ));

    let session_id = format!("answered-stale-{}", uuid::Uuid::new_v4());
    session_repo
        .upsert_session(&build_session_metadata(&session_id))
        .await
        .expect("session should be created");

    let user = build_user_message_with_text(&session_id, "msg-user", 1_000, "answered");
    let mut assistant = build_user_message(&session_id, "msg-assistant", 2_000);
    assistant.role = "assistant".to_string();
    assistant.content = vec![MCPContent::Text {
        text: "done".to_string(),
    }];

    message_repo
        .insert(&user)
        .await
        .expect("user message should persist");
    message_repo
        .insert(&assistant)
        .await
        .expect("assistant message should persist");
    queue_repo
        .enqueue(&session_id, &user.id, user.created_at)
        .await
        .expect("stale linger index should persist");

    let mut slice = message_repo
        .get_recent_slice(&session_id, 40)
        .await
        .expect("recent slice should load");

    let waiting_ids = tauri_mcp_agent_lib::agent::pending_queue::strip_pending_queue_messages(
        &session_id,
        &mut slice.items,
    )
    .await
    .expect("strip should succeed");

    assert!(
        waiting_ids.is_empty(),
        "answered prompt must not become a waiter: {waiting_ids:?}"
    );
    let filtered_ids: Vec<&str> = slice.items.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(filtered_ids, vec!["msg-user", "msg-assistant"]);

    let queue_after = queue_repo
        .list_by_session(&session_id)
        .await
        .expect("pending queue after answered stale purge");
    assert!(
        queue_after.is_empty(),
        "answered linger row must be purged: {queue_after:?}"
    );
}

#[tokio::test]
async fn strip_pending_queue_keeps_idle_incomplete_tip_via_protect() {
    // Idle session-start request with a stale pending_queue row must stay on the
    // message stack (never re-enter pending / LayeredPendingQueue only).
    let db = common::setup_test_db_with_migrations().await;
    let session_repo = SqliteSessionRepository::new(db.clone());
    let message_repo = SqliteMessageRepository::new(db.clone());
    let queue_repo = SqlitePendingQueueRepository::new(db.clone());

    tauri_mcp_agent_lib::set_message_repository(SqliteMessageRepository::new(db.clone()));
    tauri_mcp_agent_lib::set_pending_queue_repository(SqlitePendingQueueRepository::new(
        db.clone(),
    ));

    let session_id = format!("idle-tip-{}", uuid::Uuid::new_v4());
    session_repo
        .upsert_session(&build_session_metadata(&session_id))
        .await
        .expect("session should be created");

    let tip = build_user_message_with_text(&session_id, "msg-tip", 1_000, "session start");
    message_repo.insert(&tip).await.expect("tip should persist");
    queue_repo
        .enqueue(&session_id, &tip.id, tip.created_at)
        .await
        .expect("stale linger index");

    let mut slice = message_repo
        .get_recent_slice(&session_id, 40)
        .await
        .expect("recent slice should load");

    let mut protect_ids = std::collections::HashSet::new();
    if let Some(id) =
        tauri_mcp_agent_lib::agent::pending_queue::incomplete_turn_user_id(&slice.items)
    {
        protect_ids.insert(id.to_string());
    }

    let waiting_ids =
        tauri_mcp_agent_lib::agent::pending_queue::strip_pending_queue_messages_with_protect(
            &session_id,
            &mut slice.items,
            &protect_ids,
        )
        .await
        .expect("strip should succeed");

    assert!(waiting_ids.is_empty(), "idle tip must not become waiter");
    assert_eq!(
        slice
            .items
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["msg-tip"]
    );
    assert!(
        queue_repo
            .list_by_session(&session_id)
            .await
            .expect("queue")
            .is_empty(),
        "stale tip index must be purged"
    );
}
#[tokio::test]
async fn pending_queue_repository_tiers_order_and_update_persist() {
    let db = common::setup_test_db_with_migrations().await;
    let session_repo = SqliteSessionRepository::new(db.clone());
    let message_repo = SqliteMessageRepository::new(db.clone());
    let queue_repo = SqlitePendingQueueRepository::new(db);
    let session_id = format!("pending-tier-{}", uuid::Uuid::new_v4());

    session_repo
        .upsert_session(&build_session_metadata(&session_id))
        .await
        .expect("session should be created");

    // Enqueue msg-a (idle), msg-b (immediate), msg-c (idle) in that order.
    let msg_a = build_user_message(&session_id, "msg-a", 1_000);
    let msg_b = build_user_message(&session_id, "msg-b", 2_000);
    let msg_c = build_user_message(&session_id, "msg-c", 3_000);
    for (msg, tier) in [
        (&msg_a, PendingTier::Idle),
        (&msg_b, PendingTier::Immediate),
        (&msg_c, PendingTier::Idle),
    ] {
        message_repo
            .insert(msg)
            .await
            .expect("message should persist");
        queue_repo
            .enqueue_with_tier(&session_id, &msg.id, msg.created_at, tier)
            .await
            .expect("tiered enqueue should persist");
    }

    let listed = queue_repo
        .list_by_session(&session_id)
        .await
        .expect("list should succeed");
    let ids: Vec<&str> = listed.iter().map(|e| e.message_id.as_str()).collect();
    let tiers: Vec<PendingTier> = listed.iter().map(|e| e.tier).collect();
    // Tier 2 first; FIFO within each tier.
    assert_eq!(ids, vec!["msg-b", "msg-a", "msg-c"]);
    assert_eq!(
        tiers,
        vec![PendingTier::Immediate, PendingTier::Idle, PendingTier::Idle]
    );

    // Plain enqueue keeps the DB default tier (1 = idle).
    let msg_d = build_user_message(&session_id, "msg-d", 4_000);
    message_repo
        .insert(&msg_d)
        .await
        .expect("message should persist");
    queue_repo
        .enqueue(&session_id, &msg_d.id, msg_d.created_at)
        .await
        .expect("plain enqueue should persist");
    let entry_d = queue_repo
        .get(&msg_d.id)
        .await
        .expect("get should succeed")
        .expect("plain enqueue row exists");
    assert_eq!(entry_d.tier, PendingTier::Idle);

    // Promote msg-a: it leads Tier 2 by queue_seq and the change persists.
    assert!(queue_repo
        .update_tier(&msg_a.id, PendingTier::Immediate)
        .await
        .expect("update_tier should succeed"));
    let listed = queue_repo
        .list_by_session(&session_id)
        .await
        .expect("list after promote");
    let ids: Vec<&str> = listed.iter().map(|e| e.message_id.as_str()).collect();
    assert_eq!(ids, vec!["msg-a", "msg-b", "msg-c", "msg-d"]);

    // Demote msg-a back: original FIFO order is restored.
    assert!(queue_repo
        .update_tier(&msg_a.id, PendingTier::Idle)
        .await
        .expect("update_tier should succeed"));
    let listed = queue_repo
        .list_by_session(&session_id)
        .await
        .expect("list after demote");
    let ids: Vec<&str> = listed.iter().map(|e| e.message_id.as_str()).collect();
    assert_eq!(ids, vec!["msg-b", "msg-a", "msg-c", "msg-d"]);

    // Updating an unknown row reports false instead of failing.
    assert!(!queue_repo
        .update_tier("missing-message-id", PendingTier::Immediate)
        .await
        .expect("update_tier on missing row should succeed"));
}
