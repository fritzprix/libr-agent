use tauri_mcp_agent_lib::agent::state::{PendingEvent, PendingEventManager};

#[test]
fn pending_event_manager_drains_one_message_in_fifo_order() {
    let mut manager = PendingEventManager::new();
    manager.add(PendingEvent::Message("first".to_string()));
    manager.add(PendingEvent::Message("second".to_string()));
    manager.add(PendingEvent::Message("third".to_string()));

    assert_eq!(manager.drain_one_message().as_deref(), Some("first"));
    assert_eq!(
        manager.message_ids(),
        vec!["second".to_string(), "third".to_string()]
    );

    assert!(manager.remove_message("third"));
    assert_eq!(manager.message_ids(), vec!["second".to_string()]);
    assert_eq!(manager.drain_one_message().as_deref(), Some("second"));
    assert!(manager.drain_one_message().is_none());
}

#[test]
fn pending_event_manager_restore_front_preserves_fifo_after_failed_claim() {
    let mut manager = PendingEventManager::new();
    manager.add(PendingEvent::Message("first".to_string()));
    manager.add(PendingEvent::Message("second".to_string()));

    let claimed = manager.drain_one_message().expect("front item");
    assert_eq!(claimed, "first");
    manager.restore_front_message(claimed);

    assert_eq!(
        manager.message_ids(),
        vec!["first".to_string(), "second".to_string()]
    );
    assert!(manager.contains_message("first"));
}

#[test]
fn pending_event_manager_drain_messages_drains_all_in_fifo_order() {
    let mut manager = PendingEventManager::new();
    manager.add(PendingEvent::Message("first".to_string()));
    manager.add(PendingEvent::Message("second".to_string()));
    manager.add(PendingEvent::Message("third".to_string()));

    assert_eq!(
        manager.drain_messages(),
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
    manager.add(PendingEvent::Message("third".to_string()));

    manager.restore_front_pending_messages(&["first".to_string(), "second".to_string()]);

    assert_eq!(
        manager.message_ids(),
        vec![
            "first".to_string(),
            "second".to_string(),
            "third".to_string()
        ]
    );
}
