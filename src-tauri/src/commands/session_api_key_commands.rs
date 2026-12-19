use crate::server::pairing::{
    approve_pairing, get_pending_pairing, list_issued_keys, reject_pending_pairing,
    revoke_issued_key, IssuedApiKeySummary, PendingPairingInfo,
};

#[tauri::command]
pub fn get_pending_session_api_pairing() -> Option<PendingPairingInfo> {
    get_pending_pairing()
}

#[tauri::command]
pub fn approve_session_api_pairing(code: String) -> Result<IssuedApiKeySummary, String> {
    // #3582 G1.2: Tauri 2 rejects invoke() with the serialized Err value. A
    // `Serialize` struct arrives in JS as a plain object, and safeInvoke
    // (src/lib/backend/core.ts:52-54) stringifies it to "[object Object]",
    // which broke parsePairingError. Reject with the serialized PairingError
    // JSON string the frontend contract documents (session-api-keys.ts).
    approve_pairing(&code).map_err(|err| serde_json::to_string(&err).unwrap_or(err.message))
}

#[tauri::command]
pub fn reject_session_api_pairing() -> Result<(), String> {
    reject_pending_pairing()
}

#[tauri::command]
pub fn list_session_api_keys() -> Result<Vec<IssuedApiKeySummary>, String> {
    list_issued_keys()
}

#[tauri::command]
pub fn revoke_session_api_key(id: String) -> Result<(), String> {
    revoke_issued_key(&id)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #3582 G1.2 regression: the command must reject with a serialized
    /// PairingError JSON string, never the struct itself. Tauri delivers a
    /// `Serialize` struct error to JS as a plain object, and safeInvoke
    /// (src/lib/backend/core.ts:52-54) stringifies it to "[object Object]",
    /// which broke the frontend's code-based error classification.
    #[test]
    fn approve_session_api_pairing_rejects_with_serialized_pairing_error() {
        let err = approve_session_api_pairing("zzz-zzz".to_string()).unwrap_err();
        let parsed: serde_json::Value =
            serde_json::from_str(&err).expect("rejection is a JSON string");
        assert!(
            parsed["code"].as_str().is_some_and(|code| !code.is_empty()),
            "serialized PairingError carries a machine-readable code: {err}"
        );
        assert!(
            parsed["message"]
                .as_str()
                .is_some_and(|msg| !msg.is_empty()),
            "serialized PairingError carries a display message: {err}"
        );
    }
}
