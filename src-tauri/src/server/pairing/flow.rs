use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use warp::hyper::StatusCode;

use super::super::api_key::{generate_key, hash_key};
use super::key_store::{
    hash_to_hex, load_issued_keys, save_new_key, IssuedApiKey, IssuedApiKeySummary,
};

pub const PAIRING_TIMEOUT_SECS: u64 = 120;
pub const MAX_FAILED_ATTEMPTS: u32 = 3;

pub struct PendingPairing {
    pub id: String,
    pub name: String,
    pub code: String, // lowercase normalized
    pub expires_at: Instant,
    pub failed_attempts: u32,
    pub responder: tokio::sync::oneshot::Sender<Result<String, String>>,
}
pub(super) static PENDING_PAIRING: Mutex<Option<PendingPairing>> = Mutex::new(None);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPairingInfo {
    pub id: String,
    pub name: String,
    pub expires_in_seconds: u64,
}

#[derive(Debug, Deserialize)]
pub struct PairingRequestBody {
    pub name: String,
    pub code: String,
}

/// Machine-readable pairing failure. The frontend classifies on `code`
/// instead of matching English substrings (#3582), so `code` is a stable
/// contract and `message` is display-only text.
#[derive(Debug, Clone, Serialize)]
pub struct PairingError {
    pub code: String,
    pub message: String,
}

impl PairingError {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingSuccessResponse {
    pub api_key: String,
    pub name: String,
    pub id: String,
}

/// Checks if code matches `xxx-yyy` (3 alphanumeric chars, hyphen, 3 alphanumeric chars).
pub fn is_valid_pairing_code_format(code: &str) -> bool {
    let trimmed = code.trim();
    if trimmed.len() != 7 {
        return false;
    }
    let bytes = trimmed.as_bytes();
    bytes[3] == b'-'
        && bytes[0..3].iter().all(|b| b.is_ascii_alphanumeric())
        && bytes[4..7].iter().all(|b| b.is_ascii_alphanumeric())
}

/// HTTP handler implementation for `POST /api/pairings`.
pub async fn handle_pairing_request(
    body: PairingRequestBody,
) -> Result<PairingSuccessResponse, (StatusCode, String)> {
    // Fail closed if the key storage cannot be read/parsed
    if let Err(e) = load_issued_keys() {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Session API key storage is in an error state: {e}"),
        ));
    }

    let name = body.name.trim();
    if name.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "Agent name is required".to_string(),
        ));
    }
    if name.len() > 100 {
        return Err((
            StatusCode::BAD_REQUEST,
            "Agent name must be 100 characters or fewer".to_string(),
        ));
    }
    if !is_valid_pairing_code_format(&body.code) {
        return Err((
            StatusCode::BAD_REQUEST,
            "Code must be in xxx-yyy format with alphanumeric characters".to_string(),
        ));
    }

    let code_normalized = body.code.trim().to_ascii_lowercase();
    let id = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = tokio::sync::oneshot::channel();

    {
        let mut lock = PENDING_PAIRING.lock().map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to acquire pairing lock".to_string(),
            )
        })?;

        let now = Instant::now();
        if let Some(existing) = lock.as_ref() {
            if now < existing.expires_at {
                return Err((
                    StatusCode::CONFLICT,
                    "Another pairing request is already pending. Please complete or wait for it to expire."
                        .to_string(),
                ));
            }
        }

        *lock = Some(PendingPairing {
            id: id.clone(),
            name: name.to_string(),
            code: code_normalized,
            expires_at: now + Duration::from_secs(PAIRING_TIMEOUT_SECS),
            failed_attempts: 0,
            responder: tx,
        });
    }

    // Emit Tauri event to frontends
    #[cfg(feature = "gui")]
    if let Some(app_handle) = crate::state::get_app_handle() {
        use tauri::Emitter;
        let _ = app_handle.emit(
            "session_api_pairing_requested",
            PendingPairingInfo {
                id: id.clone(),
                name: name.to_string(),
                expires_in_seconds: PAIRING_TIMEOUT_SECS,
            },
        );
    }

    // Await approval or timeout
    let wait_result = tokio::time::timeout(Duration::from_secs(PAIRING_TIMEOUT_SECS), rx).await;

    match wait_result {
        Ok(Ok(Ok(api_key))) => Ok(PairingSuccessResponse {
            api_key,
            name: name.to_string(),
            id,
        }),
        Ok(Ok(Err(rejection))) => Err((StatusCode::FORBIDDEN, rejection)),
        Ok(Err(_closed)) => Err((
            StatusCode::FORBIDDEN,
            "Pairing request was cancelled".to_string(),
        )),
        Err(_timeout) => {
            if let Ok(mut lock) = PENDING_PAIRING.lock() {
                if let Some(p) = lock.as_ref() {
                    if p.id == id {
                        *lock = None;
                    }
                }
            }
            Err((
                StatusCode::REQUEST_TIMEOUT,
                "Pairing request timed out".to_string(),
            ))
        }
    }
}

pub fn get_pending_pairing() -> Option<PendingPairingInfo> {
    let mut lock = PENDING_PAIRING.lock().ok()?;
    let now = Instant::now();
    if let Some(pending) = lock.as_ref() {
        if now < pending.expires_at {
            let remaining_secs = pending.expires_at.duration_since(now).as_secs();
            return Some(PendingPairingInfo {
                id: pending.id.clone(),
                name: pending.name.clone(),
                expires_in_seconds: remaining_secs,
            });
        }
    }
    *lock = None;
    None
}

pub fn approve_pairing(code: &str) -> Result<IssuedApiKeySummary, PairingError> {
    let mut lock = PENDING_PAIRING
        .lock()
        .map_err(|e| PairingError::new("internal", format!("Lock error: {e}")))?;
    let pending_ref = lock
        .as_mut()
        .ok_or_else(|| PairingError::new("not_pending", "No pending pairing request found"))?;

    if Instant::now() >= pending_ref.expires_at {
        let _ = lock.take();
        return Err(PairingError::new("expired", "Pairing request has expired"));
    }

    let input_code = code.trim().to_ascii_lowercase();
    if input_code != pending_ref.code {
        pending_ref.failed_attempts += 1;
        if pending_ref.failed_attempts >= MAX_FAILED_ATTEMPTS {
            if let Some(p) = lock.take() {
                let _ = p.responder.send(Err(
                    "Pairing rejected: 3 incorrect code attempts".to_string()
                ));
            }
            return Err(PairingError::new(
                "cancelled",
                "Code incorrect 3 times. Pairing request cancelled.",
            ));
        }
        let remaining = MAX_FAILED_ATTEMPTS - pending_ref.failed_attempts;
        return Err(PairingError::new(
            "invalid_code",
            format!("Incorrect code. Attempts remaining: {remaining}"),
        ));
    }

    if pending_ref.responder.is_closed() {
        let _ = lock.take();
        return Err(PairingError::new(
            "closed",
            "Pairing request connection was closed by the client",
        ));
    }

    let raw_key = generate_key()
        .map_err(|e| PairingError::new("internal", format!("Failed to generate API key: {e}")))?;
    let hash = hash_key(&raw_key);
    let hex_hash = hash_to_hex(&hash);
    let now_iso = chrono::Utc::now().to_rfc3339();

    let issued = IssuedApiKey {
        id: pending_ref.id.clone(),
        name: pending_ref.name.clone(),
        key_hash: hex_hash,
        created_at: now_iso.clone(),
        revoked_at: None,
    };

    save_new_key(&issued)
        .map_err(|e| PairingError::new("internal", format!("Failed to persist issued key: {e}")))?;

    let pending = lock.take().expect("pending exists");
    let summary = IssuedApiKeySummary {
        id: pending.id,
        name: pending.name,
        created_at: now_iso,
        revoked_at: None,
    };

    let _ = pending.responder.send(Ok(raw_key));

    Ok(summary)
}

pub fn reject_pending_pairing() -> Result<(), String> {
    let mut lock = PENDING_PAIRING
        .lock()
        .map_err(|e| format!("Lock error: {e}"))?;
    let pending = lock
        .take()
        .ok_or_else(|| "No pending pairing request found".to_string())?;
    let _ = pending
        .responder
        .send(Err("Pairing request was rejected by the user".to_string()));
    Ok(())
}
