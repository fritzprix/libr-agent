//! Session API key pairing (issue #2348):
//!
//! Provides out-of-band agent pairing with 1-time code approval.
//! External agents request pairing with a 6-character code (`xxx-yyy`) and agent name.
//! LibrAgent UI prompts the user to enter the code. Upon correct entry, an API key is
//! generated, saved in hashed form to `session_api_keys.json`, and returned to the waiting agent.

mod flow;
mod key_store;

#[cfg(test)]
mod tests;

pub use flow::{
    approve_pairing, get_pending_pairing, handle_pairing_request, is_valid_pairing_code_format,
    reject_pending_pairing, PairingError, PairingRequestBody, PairingSuccessResponse,
    PendingPairing, PendingPairingInfo, MAX_FAILED_ATTEMPTS, PAIRING_TIMEOUT_SECS,
};
pub use key_store::{
    has_any_active_issued_key, hash_to_hex, hex_to_hash, invalidate_keys_cache,
    is_token_accepted_by_issued_keys, keys_file_path, list_issued_keys, load_issued_keys,
    revoke_issued_key, save_issued_keys_all, IssuedApiKey, IssuedApiKeySummary,
};

#[cfg(test)]
pub use tests::{test_env_data_dir, TestEnvDataDir};
