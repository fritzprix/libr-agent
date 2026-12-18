use std::fs;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use warp::hyper::StatusCode;

use super::super::api_key::hash_key;
use super::flow::PENDING_PAIRING;
use super::key_store::save_new_key;
use super::{
    approve_pairing, get_pending_pairing, handle_pairing_request, has_any_active_issued_key,
    hash_to_hex, hex_to_hash, invalidate_keys_cache, is_token_accepted_by_issued_keys,
    is_valid_pairing_code_format, keys_file_path, list_issued_keys, load_issued_keys,
    reject_pending_pairing, revoke_issued_key, save_issued_keys_all, IssuedApiKey,
    PairingRequestBody, PendingPairing,
};

pub struct TestEnvDataDir {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_env: Option<String>,
}

static TEST_SERIAL_LOCK: Mutex<()> = Mutex::new(());

pub fn test_env_data_dir(path: &std::path::Path) -> TestEnvDataDir {
    let lock = TEST_SERIAL_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let prev_env = std::env::var("LIBRAGENT_DATA_DIR").ok();
    std::env::set_var("LIBRAGENT_DATA_DIR", path);
    *PENDING_PAIRING.lock().unwrap_or_else(|p| p.into_inner()) = None;
    invalidate_keys_cache();
    TestEnvDataDir {
        _lock: lock,
        prev_env,
    }
}

impl Drop for TestEnvDataDir {
    fn drop(&mut self) {
        if let Some(prev) = &self.prev_env {
            std::env::set_var("LIBRAGENT_DATA_DIR", prev);
        } else {
            std::env::remove_var("LIBRAGENT_DATA_DIR");
        }
        *PENDING_PAIRING.lock().unwrap_or_else(|p| p.into_inner()) = None;
        invalidate_keys_cache();
    }
}

#[test]
fn validates_pairing_code_format() {
    assert!(is_valid_pairing_code_format("abc-123"));
    assert!(is_valid_pairing_code_format("ABC-XYZ"));
    assert!(is_valid_pairing_code_format("999-000"));
    assert!(is_valid_pairing_code_format(" a1b-c2d "));

    assert!(!is_valid_pairing_code_format(""));
    assert!(!is_valid_pairing_code_format("abc1234"));
    assert!(!is_valid_pairing_code_format("abcd-123"));
    assert!(!is_valid_pairing_code_format("abc-1234"));
    assert!(!is_valid_pairing_code_format("ab@-123"));
    assert!(!is_valid_pairing_code_format("abc_123"));
}

#[test]
fn hex_hash_round_trip() {
    let hash = [42u8; 32];
    let hex = hash_to_hex(&hash);
    assert_eq!(hex.len(), 64);
    let decoded = hex_to_hash(&hex).expect("valid hex");
    assert_eq!(hash, decoded);
}

#[tokio::test]
async fn wrong_code_three_times_cancels_request_and_issues_no_key() {
    let temp = tempfile::tempdir().unwrap();
    let _guard = test_env_data_dir(temp.path());

    let req_task = tokio::spawn(handle_pairing_request(PairingRequestBody {
        name: "test-agent".to_string(),
        code: "abc-123".to_string(),
    }));

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(get_pending_pairing().is_some());

    // Attempt 1: wrong
    let err1 = approve_pairing("wrong1").unwrap_err();
    assert_eq!(err1.code, "invalid_code");
    assert!(
        err1.message.contains("Attempts remaining: 2"),
        "{}",
        err1.message
    );

    // Attempt 2: wrong
    let err2 = approve_pairing("wrong2").unwrap_err();
    assert_eq!(err2.code, "invalid_code");
    assert!(
        err2.message.contains("Attempts remaining: 1"),
        "{}",
        err2.message
    );

    // Attempt 3: wrong -> cancelled
    let err3 = approve_pairing("wrong3").unwrap_err();
    assert_eq!(err3.code, "cancelled");
    assert!(err3.message.contains("cancelled"), "{}", err3.message);

    // Request task gets forbidden
    let res = req_task.await.unwrap();
    assert!(res.is_err());
    let (status, msg) = res.unwrap_err();
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(msg.contains("3 incorrect code attempts"));

    // No pending pairing, no keys issued
    assert!(get_pending_pairing().is_none());
    assert!(load_issued_keys().unwrap().is_empty());
}

#[tokio::test]
async fn second_request_while_pending_returns_conflict_409() {
    let temp = tempfile::tempdir().unwrap();
    let _guard = test_env_data_dir(temp.path());

    let req_task = tokio::spawn(handle_pairing_request(PairingRequestBody {
        name: "agent-1".to_string(),
        code: "aaa-111".to_string(),
    }));

    tokio::time::sleep(Duration::from_millis(50)).await;

    let conflict = handle_pairing_request(PairingRequestBody {
        name: "agent-2".to_string(),
        code: "bbb-222".to_string(),
    })
    .await;

    assert!(conflict.is_err());
    let (status, msg) = conflict.unwrap_err();
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(msg.contains("Another pairing request is already pending"));

    // Clean up first task by rejecting it
    reject_pending_pairing().unwrap();
    let _ = req_task.await;
}

#[tokio::test]
async fn expired_request_cannot_be_approved() {
    let temp = tempfile::tempdir().unwrap();
    let _guard = test_env_data_dir(temp.path());

    let (tx, _rx) = tokio::sync::oneshot::channel();
    {
        let mut lock = PENDING_PAIRING.lock().unwrap();
        *lock = Some(PendingPairing {
            id: "test-id".to_string(),
            name: "agent".to_string(),
            code: "exp-123".to_string(),
            expires_at: Instant::now() - Duration::from_secs(1),
            failed_attempts: 0,
            responder: tx,
        });
    }

    let err = approve_pairing("exp-123").unwrap_err();
    assert_eq!(err.code, "expired");
    assert!(err.message.contains("expired"), "{}", err.message);
    assert!(get_pending_pairing().is_none());
}

#[tokio::test]
async fn revoked_key_is_rejected_by_is_token_accepted_by_issued_keys() {
    let temp = tempfile::tempdir().unwrap();
    let _guard = test_env_data_dir(temp.path());

    let req_task = tokio::spawn(handle_pairing_request(PairingRequestBody {
        name: "agent-d".to_string(),
        code: "ddd-444".to_string(),
    }));

    tokio::time::sleep(Duration::from_millis(50)).await;
    let summary = approve_pairing("ddd-444").unwrap();
    let resp = req_task.await.unwrap().unwrap();

    assert_eq!(summary.id, resp.id);
    assert!(is_token_accepted_by_issued_keys(&resp.api_key));

    // Revoke the key
    revoke_issued_key(&resp.id).unwrap();

    // Must now be rejected
    assert!(!is_token_accepted_by_issued_keys(&resp.api_key));
}

#[test]
fn file_not_found_treated_as_zero_keys() {
    let temp = tempfile::tempdir().unwrap();
    let _guard = test_env_data_dir(temp.path());

    let keys = load_issued_keys().expect("missing file should yield Ok([])");
    assert!(keys.is_empty());

    let has_keys = has_any_active_issued_key().expect("should return Ok(false)");
    assert!(!has_keys);

    let list = list_issued_keys().expect("should return Ok([])");
    assert!(list.is_empty());
}

#[test]
fn corrupted_key_file_fails_closed_and_prevents_overwrite() {
    let temp = tempfile::tempdir().unwrap();
    let _guard = test_env_data_dir(temp.path());

    let file_path = keys_file_path();
    let bad_content = "{corrupted json content";
    fs::write(&file_path, bad_content).unwrap();

    // 1. Reading fails closed with Err
    assert!(load_issued_keys().is_err());
    assert!(has_any_active_issued_key().is_err());
    assert!(list_issued_keys().is_err());

    // 2. save_new_key refuses to overwrite
    let sample = IssuedApiKey {
        id: "key-sample".to_string(),
        name: "sample".to_string(),
        key_hash: "a".repeat(64),
        created_at: chrono::Utc::now().to_rfc3339(),
        revoked_at: None,
    };
    assert!(save_new_key(&sample).is_err());
    let on_disk = fs::read_to_string(&file_path).unwrap();
    assert_eq!(on_disk, bad_content, "file must not be overwritten");

    // 3. revoke_issued_key refuses to overwrite
    assert!(revoke_issued_key("key-sample").is_err());
    let on_disk_after_revoke = fs::read_to_string(&file_path).unwrap();
    assert_eq!(
        on_disk_after_revoke, bad_content,
        "file must not be overwritten on revoke"
    );
}

#[cfg(unix)]
#[test]
fn unreadable_key_file_fails_closed_and_prevents_overwrite() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let _guard = test_env_data_dir(temp.path());

    let file_path = keys_file_path();
    let sample = IssuedApiKey {
        id: "key-1".to_string(),
        name: "test".to_string(),
        key_hash: "b".repeat(64),
        created_at: chrono::Utc::now().to_rfc3339(),
        revoked_at: None,
    };
    save_issued_keys_all(&[sample.clone()]).unwrap();

    // Case A: Mode 0644 (accessible to others -> rejected under 0600 policy)
    fs::set_permissions(&file_path, fs::Permissions::from_mode(0o644)).unwrap();
    invalidate_keys_cache();

    assert!(load_issued_keys().is_err());
    assert!(has_any_active_issued_key().is_err());
    assert!(save_new_key(&sample).is_err());
    assert!(revoke_issued_key("key-1").is_err());

    // Case B: Mode 0000 (completely unreadable)
    fs::set_permissions(&file_path, fs::Permissions::from_mode(0o000)).unwrap();
    invalidate_keys_cache();

    assert!(load_issued_keys().is_err());
    assert!(has_any_active_issued_key().is_err());
    assert!(save_new_key(&sample).is_err());
    assert!(revoke_issued_key("key-1").is_err());

    // Restore permission for clean tempdir cleanup
    let _ = fs::set_permissions(&file_path, fs::Permissions::from_mode(0o600));
}

#[test]
fn key_revocation_removes_entry_from_file() {
    let temp = tempfile::tempdir().unwrap();
    let _guard = test_env_data_dir(temp.path());

    let file_path = keys_file_path();
    let key1 = IssuedApiKey {
        id: "key-1".to_string(),
        name: "agent-1".to_string(),
        key_hash: "1".repeat(64),
        created_at: chrono::Utc::now().to_rfc3339(),
        revoked_at: None,
    };
    let key2 = IssuedApiKey {
        id: "key-2".to_string(),
        name: "agent-2".to_string(),
        key_hash: "2".repeat(64),
        created_at: chrono::Utc::now().to_rfc3339(),
        revoked_at: None,
    };

    save_issued_keys_all(&[key1.clone(), key2.clone()]).unwrap();
    let disk_initial = fs::read_to_string(&file_path).unwrap();
    assert!(disk_initial.contains("key-1"));
    assert!(disk_initial.contains("key-2"));

    // Revoke/delete key-1
    revoke_issued_key("key-1").unwrap();

    // Raw file check: key-1 must NOT remain in the file
    let disk_after_k1 = fs::read_to_string(&file_path).unwrap();
    assert!(!disk_after_k1.contains("key-1"));
    assert!(disk_after_k1.contains("key-2"));

    let list = list_issued_keys().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, "key-2");

    // Revoke/delete key-2
    revoke_issued_key("key-2").unwrap();

    let disk_after_k2 = fs::read_to_string(&file_path).unwrap();
    assert!(!disk_after_k2.contains("key-2"));
    assert_eq!(list_issued_keys().unwrap().len(), 0);

    // Deleting already deleted key returns error
    assert!(revoke_issued_key("key-1").is_err());
}

#[test]
fn atomic_write_creates_valid_file_with_0600_permissions() {
    let temp = tempfile::tempdir().unwrap();
    let _guard = test_env_data_dir(temp.path());

    let file_path = keys_file_path();
    let sample = IssuedApiKey {
        id: "key-atomic".to_string(),
        name: "atomic-agent".to_string(),
        key_hash: "c".repeat(64),
        created_at: chrono::Utc::now().to_rfc3339(),
        revoked_at: None,
    };

    save_issued_keys_all(&[sample.clone()]).unwrap();
    assert!(file_path.exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&file_path).unwrap().permissions().mode();
        assert_eq!(
            mode & 0o777,
            0o600,
            "file must have 0600 mode on unix (got {mode:o})"
        );
    }

    let loaded = load_issued_keys().unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].id, "key-atomic");
}

#[tokio::test]
async fn persisted_file_contains_only_hash_never_raw_key() {
    let temp = tempfile::tempdir().unwrap();
    let _guard = test_env_data_dir(temp.path());

    let req_task = tokio::spawn(handle_pairing_request(PairingRequestBody {
        name: "agent-e".to_string(),
        code: "eee-555".to_string(),
    }));

    tokio::time::sleep(Duration::from_millis(50)).await;
    let summary = approve_pairing("eee-555").unwrap();
    let resp = req_task.await.unwrap().unwrap();

    let path = keys_file_path();
    let contents = std::fs::read_to_string(&path).unwrap();

    // Raw key must NEVER appear in the persisted JSON file
    assert!(!contents.contains(&resp.api_key));

    // Hex hash of the key must appear
    let expected_hex = hash_to_hex(&hash_key(&resp.api_key));
    assert!(contents.contains(&expected_hex));
    assert!(contents.contains(&summary.id));
}
