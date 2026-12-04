use super::*;
use crate::agent::poll_tracker::PollTracker;
use chrono::Utc;
use tokio::fs;

#[tokio::test]
async fn test_create_process_registry() {
    let registry = create_process_registry();
    assert!(registry.read().await.entries.is_empty());
}

#[tokio::test]
async fn test_tail_lines() {
    // Create temp file
    let temp_dir = std::env::temp_dir();
    let test_file = temp_dir.join("test_tail.txt");

    let content = "line1\nline2\nline3\nline4\nline5\n";
    fs::write(&test_file, content).await.unwrap();

    // Test tail
    let lines = tail_lines(&test_file, 3).await.unwrap();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0], "line3");
    assert_eq!(lines[2], "line5");

    // Cleanup
    let _ = fs::remove_file(&test_file).await;
}

#[tokio::test]
async fn test_tail_lines_max_limit() {
    let temp_dir = std::env::temp_dir();
    let test_file = temp_dir.join("test_tail_max.txt");

    // Create 200 lines
    let mut content = String::new();
    for i in 1..=200 {
        content.push_str(&format!("line{}\n", i));
    }
    fs::write(&test_file, content).await.unwrap();

    // Request 200 lines, should get max 100
    let lines = tail_lines(&test_file, 200).await.unwrap();
    assert_eq!(lines.len(), 100);
    assert_eq!(lines[0], "line101");
    assert_eq!(lines[99], "line200");

    // Cleanup
    let _ = fs::remove_file(&test_file).await;
}

#[tokio::test]
async fn test_head_lines() {
    let temp_dir = std::env::temp_dir();
    let test_file = temp_dir.join("test_head.txt");

    let content = "line1\nline2\nline3\nline4\nline5\n";
    fs::write(&test_file, content).await.unwrap();

    let lines = head_lines(&test_file, 3).await.unwrap();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0], "line1");
    assert_eq!(lines[2], "line3");

    let _ = fs::remove_file(&test_file).await;
}

#[tokio::test]
async fn test_read_lines_page_reports_snapshot_and_truncation() {
    let temp_dir = std::env::temp_dir();
    let test_file = temp_dir.join("test_lines_page.txt");

    let mut content = String::new();
    for index in 1..=205 {
        content.push_str(&format!("line {index}\n"));
    }
    fs::write(&test_file, content).await.unwrap();

    let first_page = read_lines_page(&test_file, 0, 100).await.unwrap();
    assert_eq!(first_page.total_lines, 205);
    assert_eq!(first_page.lines.len(), 100);
    assert_eq!(first_page.lines.first().map(String::as_str), Some("line 1"));
    assert!(!first_page.truncated);

    let final_page = read_lines_page(&test_file, 200, 100).await.unwrap();
    assert_eq!(final_page.lines.len(), 5);
    assert_eq!(
        final_page.lines.last().map(String::as_str),
        Some("line 205")
    );

    fs::write(
        &test_file,
        "line 1\n[Output truncated: size limit exceeded]\n",
    )
    .await
    .unwrap();
    let truncated_page = read_lines_page(&test_file, 0, 100).await.unwrap();
    assert!(truncated_page.truncated);

    fs::write(&test_file, "").await.unwrap();
    let empty_page = read_lines_page(&test_file, 0, 100).await.unwrap();
    assert!(empty_page.lines.is_empty());
    assert_eq!(empty_page.total_lines, 0);
    assert!(!empty_page.truncated);

    let _ = fs::remove_file(&test_file).await;
}

#[tokio::test]
async fn test_get_file_size() {
    let temp_dir = std::env::temp_dir();
    let test_file = temp_dir.join("test_size.txt");

    let content = "Hello, World!";
    fs::write(&test_file, content).await.unwrap();

    let size = get_file_size(&test_file).await;
    assert_eq!(size, content.len() as u64);

    let _ = fs::remove_file(&test_file).await;
}

#[tokio::test]
async fn test_nonexistent_file() {
    let temp_dir = std::env::temp_dir();
    let test_file = temp_dir.join("nonexistent.txt");

    let lines = tail_lines(&test_file, 10).await.unwrap();
    assert!(lines.is_empty());

    let lines = head_lines(&test_file, 10).await.unwrap();
    assert!(lines.is_empty());

    let size = get_file_size(&test_file).await;
    assert_eq!(size, 0);
}

#[test]
fn test_process_entry_initialization_with_poll_tracking() {
    let entry = ProcessEntry {
        id: "test-123".to_string(),
        name: None,
        session_id: "session-1".to_string(),
        command: "test command".to_string(),
        status: ProcessStatus::Starting,
        pid: None,
        exit_code: None,
        started_at: Utc::now(),
        finished_at: None,
        stdout_path: "/tmp/stdout".to_string(),
        stderr_path: "/tmp/stderr".to_string(),
        stdout_size: 0,
        stderr_size: 0,
        last_poll_at: None,
        poll_count: 0,
        poll_tracker: PollTracker::default(),
        first_running_poll_at: None,
    };

    assert_eq!(entry.poll_count, 0);
    assert_eq!(entry.poll_tracker.consecutive_identical(), 0);
    assert!(entry.last_poll_at.is_none());
    assert!(entry.first_running_poll_at.is_none());
}

#[test]
fn test_process_entry_serialization_deserialization() {
    let entry = ProcessEntry {
        id: "test-456".to_string(),
        name: None,
        session_id: "session-2".to_string(),
        command: "echo hello".to_string(),
        status: ProcessStatus::Running,
        pid: Some(12345),
        exit_code: None,
        started_at: Utc::now(),
        finished_at: None,
        stdout_path: "/tmp/test/stdout".to_string(),
        stderr_path: "/tmp/test/stderr".to_string(),
        stdout_size: 100,
        stderr_size: 50,
        last_poll_at: Some(Utc::now()),
        poll_count: 5,
        poll_tracker: {
            let mut tracker = PollTracker::default();
            for _ in 0..3 {
                tracker.observe("running", 99);
            }
            tracker
        },
        first_running_poll_at: Some(Utc::now()),
    };

    // Test serialization
    let json = serde_json::to_string(&entry).unwrap();
    let deserialized: ProcessEntry = serde_json::from_str(&json).unwrap();

    assert_eq!(entry.id, deserialized.id);
    assert_eq!(entry.poll_count, deserialized.poll_count);
    assert_eq!(
        entry.poll_tracker.consecutive_identical(),
        deserialized.poll_tracker.consecutive_identical()
    );
    assert!(deserialized.last_poll_at.is_some());
    assert!(deserialized.first_running_poll_at.is_some());
}

#[test]
fn test_process_entry_deserialization_backward_compatibility() {
    // Old JSON without poll tracking fields
    let old_json = r#"{
        "id": "test-789",
        "session_id": "session-3",
        "command": "ls -la",
        "status": "Running",
        "pid": 99999,
        "exit_code": null,
        "started_at": "2025-01-01T00:00:00Z",
        "finished_at": null,
        "stdout_path": "/tmp/old/stdout",
        "stderr_path": "/tmp/old/stderr",
        "stdout_size": 200,
        "stderr_size": 100
    }"#;

    // Should deserialize successfully with default values for new fields
    let entry: ProcessEntry = serde_json::from_str(old_json).unwrap();

    assert_eq!(entry.id, "test-789");
    assert_eq!(entry.poll_count, 0); // Default value
    assert_eq!(entry.poll_tracker.consecutive_identical(), 0); // Default value
    assert!(entry.last_poll_at.is_none()); // Default value
    assert!(entry.first_running_poll_at.is_none()); // Default value
}

// ── SP1: Process completion notifier regression tests ─────────────────

/// SP1: A freshly created process registry has an empty completion_notifiers map.
#[test]
fn test_sp1_sp2_fresh_registry_has_empty_notifiers() {
    let registry_arc = create_process_registry();
    // Use try_read to avoid async — we just need to inspect the field.
    let registry = registry_arc.try_read().unwrap();
    assert!(
        registry.completion_notifiers.is_empty(),
        "New registry should have no completion notifiers"
    );
}

/// SP1: A notifier inserted into the registry wakes a waiting task when fired.
#[tokio::test]
async fn test_sp1_sp2_completion_notifier_wakes_waiter() {
    use std::sync::Arc;
    use tokio::sync::Notify;
    use tokio::time::{timeout, Duration};

    let notifier = Arc::new(Notify::new());
    let notifier_for_waiter = Arc::clone(&notifier);

    // Spawn a task that waits on the notifier.
    let waiter = tokio::spawn(async move {
        notifier_for_waiter.notified().await;
    });

    // Yield to let the waiter register before firing.
    tokio::task::yield_now().await;

    // Fire — simulates what async_exec / handle_stop_process does on completion.
    notifier.notify_waiters();

    let result = timeout(Duration::from_millis(100), waiter).await;
    assert!(
        result.is_ok(),
        "Waiter should wake within 100ms when completion notifier fires"
    );
}

/// SP1: notify_waiters fired BEFORE a waiter registers does not unblock it
/// (non-persistent — tokio::Notify semantics validated here).
#[tokio::test]
async fn test_sp1_sp2_stale_notify_does_not_wake_late_waiter() {
    use std::sync::Arc;
    use tokio::sync::Notify;
    use tokio::time::{timeout, Duration};

    let notifier = Arc::new(Notify::new());

    // Fire BEFORE anyone waits.
    notifier.notify_waiters();

    // A waiter registering AFTER the fire should NOT immediately unblock.
    let notifier_clone = Arc::clone(&notifier);
    let blocked = timeout(Duration::from_millis(20), async move {
        notifier_clone.notified().await;
    })
    .await;

    assert!(
        blocked.is_err(),
        "notify_waiters() (non-persistent) must not unblock a future waiter"
    );
}
