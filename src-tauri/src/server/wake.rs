//! Per-session wake tokens for process-completion callbacks.
//!
//! A long-running process started by a session calls
//! `POST /api/sessions/<id>/wake/<token>` when it finishes. The token is minted
//! lazily per session, kept only in memory, and revoked when the session is
//! terminated or deleted, so callbacks from orphaned processes (or after an app
//! restart) are rejected. Tokens must never be logged or shown to the model:
//! shells receive the full URL through [`WAKE_URL_ENV`] instead, and tool
//! results are passed through [`redact_wake_tokens`] before they reach the
//! model, the UI or stored history.
//!
//! The wake route is authorized by this token alone and is exempt from the
//! Session API key. Managed Docker containers reach it through the wake-only
//! listener (see `wake_listener`), where the token is the only credential, so
//! it is a CSPRNG value (at least 128 bits) compared in constant time. Every
//! other route stays loopback-only and key-guarded. Contract:
//! `docs/architecture/session-wake-contract.md`.

use dashmap::DashMap;
use once_cell::sync::Lazy;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;

/// Environment variable carrying this session's wake URL into shell processes.
pub const WAKE_URL_ENV: &str = "LIBRAGENT_WAKE_URL";

/// Hex characters in a wake token (two UUIDv4 values, 244 random bits).
const WAKE_TOKEN_HEX_LEN: usize = 64;
const _: () = assert!(WAKE_TOKEN_HEX_LEN * 4 >= 128);

/// Host name containers use to reach the host (mapped with `--add-host` on Linux).
pub const DOCKER_HOST_NAME: &str = "host.docker.internal";

const MAX_SUMMARY_CHARS: usize = 2_000;
const MAX_LOG_PATH_CHARS: usize = 1_024;

static WAKE_TOKENS: Lazy<DashMap<String, String>> = Lazy::new(DashMap::new);

const REDACTED_TOKEN: &str = "[redacted]";

/// Any wake URL path, including tokens of other or revoked sessions.
static WAKE_PATH_TOKEN: Lazy<Regex> = Lazy::new(|| {
    Regex::new(&format!("/wake/[0-9a-f]{{{WAKE_TOKEN_HEX_LEN}}}")).expect("valid wake token regex")
});

fn mint_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

/// Returns the session's wake token, minting one on first use.
pub fn wake_token_for(session_id: &str) -> String {
    WAKE_TOKENS
        .entry(session_id.to_string())
        .or_insert_with(mint_token)
        .clone()
}

/// Full wake URL for a session (contains the secret token).
pub fn wake_url_for(session_id: &str) -> String {
    wake_url(
        &format!("127.0.0.1:{}", super::active_http_port()),
        session_id,
    )
}

/// Wake URL for a managed Docker container, starting the wake listener if
/// needed, or `None` when it cannot run.
pub async fn docker_wake_url_for(session_id: &str) -> Option<String> {
    let port = super::wake_listener::ensure_running().await?;
    Some(wake_url(&format!("{DOCKER_HOST_NAME}:{port}"), session_id))
}

fn wake_url(authority: &str, session_id: &str) -> String {
    format!(
        "http://{authority}/api/sessions/{session_id}/wake/{}",
        wake_token_for(session_id)
    )
}

/// Invalidates the session's token; later callbacks with it are rejected.
pub fn revoke_wake_token(session_id: &str) {
    WAKE_TOKENS.remove(session_id);
}

/// Constant-time check of `token` against the session's current token.
pub fn verify_wake_token(session_id: &str, token: &str) -> bool {
    let Some(expected) = WAKE_TOKENS.get(session_id) else {
        return false;
    };
    let expected = expected.as_bytes();
    let given = token.as_bytes();
    if expected.len() != given.len() {
        return false;
    }
    expected
        .iter()
        .zip(given)
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

/// Replaces wake tokens in `text`: every `/wake/<token>` path, plus the
/// session's current token wherever it appears on its own.
pub fn redact_wake_tokens<'a>(session_id: &str, text: &'a str) -> Cow<'a, str> {
    let redacted = WAKE_PATH_TOKEN.replace_all(text, "/wake/[redacted]");
    match WAKE_TOKENS.get(session_id) {
        Some(token) if redacted.contains(token.as_str()) => {
            Cow::Owned(redacted.replace(token.as_str(), REDACTED_TOKEN))
        }
        _ => redacted,
    }
}

/// [`redact_wake_tokens`] applied to every string inside a JSON value.
pub fn redact_wake_tokens_in_value(session_id: &str, value: &mut Value) {
    match value {
        Value::String(text) => {
            if let Cow::Owned(redacted) = redact_wake_tokens(session_id, text) {
                *text = redacted;
            }
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| redact_wake_tokens_in_value(session_id, item)),
        Value::Object(map) => map
            .values_mut()
            .for_each(|item| redact_wake_tokens_in_value(session_id, item)),
        _ => {}
    }
}

/// Callback body. Every field is optional so `curl -X POST "$LIBRAGENT_WAKE_URL"`
/// with no body still wakes the session.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WakePayload {
    pub status: Option<String>,
    pub exit_code: Option<i64>,
    pub summary: Option<String>,
    pub log_path: Option<String>,
    /// Waiting-tier override for a busy session (#3859): `"idle"` opts back
    /// into Tier 1 (claimed when the running workflow finishes). Omitted or
    /// absent means Tier 2 — see [`WakePayload::resolved_tier`].
    pub tier: Option<crate::models::pending::PendingTier>,
}

fn truncate_chars(value: &str, max: usize) -> String {
    let trimmed = value.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max).collect();
    out.push('…');
    out
}

impl WakePayload {
    /// The waiting tier this wake resolves to (#3859): the explicit override,
    /// else Tier 2 (`immediate`) — a wake callback is a process-completion
    /// signal and must land at the start of the next LLM turn, not wait for
    /// the whole workflow to finish.
    pub fn resolved_tier(&self) -> crate::models::pending::PendingTier {
        self.tier
            .unwrap_or(crate::models::pending::PendingTier::Immediate)
    }

    /// `success` / `failure` from `status`, else derived from `exitCode`.
    fn resolved_status(&self) -> &str {
        match self.status.as_deref().map(str::trim) {
            Some(status) if !status.is_empty() => status,
            _ => match self.exit_code {
                Some(0) => "success",
                Some(_) => "failure",
                None => "unknown",
            },
        }
    }

    /// Message delivered to the woken session.
    pub fn to_message(&self) -> String {
        let mut lines = vec![format!(
            "[wake callback] Background process finished: status={}",
            truncate_chars(self.resolved_status(), 32)
        )];
        if let Some(code) = self.exit_code {
            lines.push(format!("exitCode: {code}"));
        }
        if let Some(path) = self.log_path.as_deref().filter(|p| !p.trim().is_empty()) {
            lines.push(format!(
                "logPath: {}",
                truncate_chars(path, MAX_LOG_PATH_CHARS)
            ));
        }
        if let Some(summary) = self.summary.as_deref().filter(|s| !s.trim().is_empty()) {
            lines.push(format!(
                "summary: {}",
                truncate_chars(summary, MAX_SUMMARY_CHARS)
            ));
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_stable_until_revoked() {
        let id = "wake-test-stable";
        let first = wake_token_for(id);
        assert_eq!(first.len(), 64);
        assert_eq!(first, wake_token_for(id));
        assert!(verify_wake_token(id, &first));

        revoke_wake_token(id);
        assert!(!verify_wake_token(id, &first));
        assert_ne!(first, wake_token_for(id));
        revoke_wake_token(id);
    }

    #[test]
    fn token_is_bound_to_its_session() {
        let a = wake_token_for("wake-test-a");
        wake_token_for("wake-test-b");
        assert!(!verify_wake_token("wake-test-b", &a));
        assert!(!verify_wake_token("wake-test-unknown", &a));
        assert!(!verify_wake_token("wake-test-a", ""));
        assert!(!verify_wake_token("wake-test-a", &a[..63]));
        revoke_wake_token("wake-test-a");
        revoke_wake_token("wake-test-b");
    }

    #[test]
    fn redacts_wake_url_and_bare_token() {
        let id = "wake-test-redact";
        let token = wake_token_for(id);
        let other = wake_token_for("wake-test-redact-other");
        let text = format!(
            "LIBRAGENT_WAKE_URL=http://127.0.0.1:3030/api/sessions/{id}/wake/{token}\n\
             tail={token}\nother=/wake/{other}"
        );

        let redacted = redact_wake_tokens(id, &text);
        assert!(!redacted.contains(&token));
        assert!(!redacted.contains(&other));
        assert!(redacted.contains(&format!("/api/sessions/{id}/wake/[redacted]")));
        assert!(redacted.contains("tail=[redacted]"));

        assert!(matches!(
            redact_wake_tokens(id, "no secrets here"),
            Cow::Borrowed(_)
        ));

        let mut value = serde_json::json!({ "stdout": [text], "exitCode": 0 });
        redact_wake_tokens_in_value(id, &mut value);
        assert!(!value.to_string().contains(&token));
        assert_eq!(value["exitCode"], 0);

        revoke_wake_token(id);
        revoke_wake_token("wake-test-redact-other");
    }

    #[test]
    fn message_derives_status_from_exit_code() {
        let payload = WakePayload {
            exit_code: Some(2),
            log_path: Some("build.log".into()),
            ..WakePayload::default()
        };
        let message = payload.to_message();
        assert!(message.contains("status=failure"));
        assert!(message.contains("exitCode: 2"));
        assert!(message.contains("logPath: build.log"));

        let ok = WakePayload {
            exit_code: Some(0),
            ..WakePayload::default()
        };
        assert!(ok.to_message().contains("status=success"));
        assert!(WakePayload::default()
            .to_message()
            .contains("status=unknown"));
    }

    #[test]
    fn message_truncates_long_summary() {
        let payload = WakePayload {
            summary: Some("x".repeat(MAX_SUMMARY_CHARS + 50)),
            ..WakePayload::default()
        };
        let message = payload.to_message();
        assert!(message.ends_with('…'));
        assert!(message.len() < MAX_SUMMARY_CHARS + 200);
    }
}

#[cfg(test)]
mod token_policy_tests {
    use super::*;

    #[test]
    fn tokens_have_the_declared_length_and_are_hex() {
        let token = mint_token();
        assert_eq!(token.len(), WAKE_TOKEN_HEX_LEN);
        assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(token, mint_token());
    }

    #[test]
    fn redaction_covers_exactly_the_declared_token_length() {
        let token = mint_token();
        let text = format!("curl http://h:1/api/sessions/s/wake/{token}");
        assert_eq!(
            redact_wake_tokens("other", &text),
            "curl http://h:1/api/sessions/s/wake/[redacted]"
        );
    }

    #[tokio::test]
    async fn docker_url_needs_a_running_listener() {
        // Not installed in unit tests, so the listener cannot start.
        assert!(docker_wake_url_for("s").await.is_none());
    }
}
