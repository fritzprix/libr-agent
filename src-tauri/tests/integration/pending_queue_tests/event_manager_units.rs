use tauri_mcp_agent_lib::agent::state::{ClaimScope, PendingEvent, PendingEventManager};
use tauri_mcp_agent_lib::models::pending::PendingTier;

#[test]
fn pending_event_manager_drains_one_message_in_fifo_order() {
    let mut manager = PendingEventManager::new();
    manager.add(PendingEvent::Message {
        id: "first".to_string(),
        tier: PendingTier::Idle,
    });
    manager.add(PendingEvent::Message {
        id: "second".to_string(),
        tier: PendingTier::Idle,
    });
    manager.add(PendingEvent::Message {
        id: "third".to_string(),
        tier: PendingTier::Idle,
    });

    assert_eq!(
        manager
            .drain_one_message(ClaimScope::All)
            .map(|event| event.message_id().to_string()),
        Some("first".to_string())
    );
    assert_eq!(
        manager.message_ids(),
        vec!["second".to_string(), "third".to_string()]
    );

    assert!(manager.remove_message("third").is_some());
    assert_eq!(manager.message_ids(), vec!["second".to_string()]);
    assert_eq!(
        manager
            .drain_one_message(ClaimScope::All)
            .map(|event| event.message_id().to_string()),
        Some("second".to_string())
    );
    assert!(manager.drain_one_message(ClaimScope::All).is_none());
}

#[test]
fn pending_event_manager_restore_front_preserves_fifo_after_failed_claim() {
    let mut manager = PendingEventManager::new();
    manager.add(PendingEvent::Message {
        id: "first".to_string(),
        tier: PendingTier::Idle,
    });
    manager.add(PendingEvent::Message {
        id: "second".to_string(),
        tier: PendingTier::Idle,
    });

    let claimed = manager
        .drain_one_message(ClaimScope::All)
        .expect("front item");
    assert_eq!(claimed.message_id(), "first");
    manager.restore_front_pending_messages(&[claimed]);

    assert_eq!(
        manager.message_ids(),
        vec!["first".to_string(), "second".to_string()]
    );
    assert!(manager.contains_message("first"));
}

#[test]
fn pending_event_manager_drain_messages_drains_all_in_fifo_order() {
    let mut manager = PendingEventManager::new();
    manager.add(PendingEvent::Message {
        id: "first".to_string(),
        tier: PendingTier::Idle,
    });
    manager.add(PendingEvent::Message {
        id: "second".to_string(),
        tier: PendingTier::Idle,
    });
    manager.add(PendingEvent::Message {
        id: "third".to_string(),
        tier: PendingTier::Idle,
    });

    assert_eq!(
        manager.drain_messages(ClaimScope::All),
        vec![
            "first".to_string(),
            "second".to_string(),
            "third".to_string()
        ]
    );
    assert!(manager.message_ids().is_empty());
}

#[test]
fn pending_event_manager_restore_front_pending_messages_preserves_batch_order() {
    let mut manager = PendingEventManager::new();
    manager.add(PendingEvent::Message {
        id: "third".to_string(),
        tier: PendingTier::Idle,
    });

    manager.restore_front_pending_messages(&[
        PendingEvent::Message {
            id: "first".to_string(),
            tier: PendingTier::Idle,
        },
        PendingEvent::Message {
            id: "second".to_string(),
            tier: PendingTier::Idle,
        },
    ]);

    assert_eq!(
        manager.message_ids(),
        vec![
            "first".to_string(),
            "second".to_string(),
            "third".to_string()
        ]
    );
}
