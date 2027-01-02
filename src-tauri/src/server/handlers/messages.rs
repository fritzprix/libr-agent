use crate::agent::AgentSessionManager;
use crate::models::chat::MessageSource;
use std::sync::Arc;
use warp::{http::StatusCode, Rejection, Reply};

use super::helpers::{
    map_message_for_http, open_gate, resolve_error_reply, resolve_http_session_ref,
};
use super::types::{ErrorResponse, GetMessagesQuery, SendMessageRequest, SendMessageResponse};

const DEFAULT_MESSAGES_LIMIT: u64 = 50;
const MAX_MESSAGES_LIMIT: u64 = 1000;

/// Resolves a message-page limit to the shared HTTP bounds (default 50,
/// maximum 1000). `pub(crate)` for the remote Session API (#3659), which
/// pages messages with the same rules.
pub(crate) fn resolve_messages_limit(limit: Option<u64>) -> Result<u64, (StatusCode, String)> {
    let limit = limit.unwrap_or(DEFAULT_MESSAGES_LIMIT);
    if (1..=MAX_MESSAGES_LIMIT).contains(&limit) {
        Ok(limit)
    } else {
        Err((
            StatusCode::BAD_REQUEST,
            format!(
                "Invalid limit {}: must be between 1 and {}",
                limit, MAX_MESSAGES_LIMIT
            ),
        ))
    }
}

pub async fn get_messages(
    id: String,
    query: GetMessagesQuery,
    manager: Arc<AgentSessionManager>,
) -> Result<impl Reply, Rejection> {
    let limit = match resolve_messages_limit(query.limit) {
        Ok(limit) => limit,
        Err((status, error)) => return Ok(resolve_error_reply(status, error)),
    };

    let id = match resolve_http_session_ref(&id).await {
        Ok(id) => id,
        Err((status, error)) => return Ok(resolve_error_reply(status, error)),
    };

    // Validate session existence before fetching messages.
    // Without this check the message repo silently returns an empty list
    // for any unknown session ID, masking bugs.
    match manager.get_session(&id).await {
        Ok(None) => {
            return Ok(warp::reply::with_status(
                warp::reply::json(&ErrorResponse {
                    error: format!("Session not found: {}", id),
                }),
                StatusCode::NOT_FOUND,
            ))
        }
        Err(e) => {
            return Ok(warp::reply::with_status(
                warp::reply::json(&ErrorResponse {
                    error: format!("Failed to validate session: {}", e),
                }),
                StatusCode::INTERNAL_SERVER_ERROR,
            ))
        }
        Ok(Some(_)) => {} // Session exists, proceed
    }

    let repo = crate::state::get_message_repository();
    use crate::repositories::message_repository::MessageRepository;

    match repo.get_messages_by_session(&id, limit).await {
        Ok(messages) => {
            let messages: Vec<_> = messages.into_iter().map(map_message_for_http).collect();
            Ok(warp::reply::with_status(
                warp::reply::json(&serde_json::json!({ "messages": messages })),
                StatusCode::OK,
            ))
        }
        Err(e) => Ok(warp::reply::with_status(
            warp::reply::json(&ErrorResponse {
                error: format!("Failed to fetch messages: {}", e),
            }),
            StatusCode::INTERNAL_SERVER_ERROR,
        )),
    }
}

pub async fn send_message(
    id: String,
    manager: Arc<AgentSessionManager>,
    body: SendMessageRequest,
    attachment: Option<String>,
) -> Result<impl Reply, Rejection> {
    // Sending to a session is opening it: refused while another live process
    // owns it; otherwise this frontend takes ownership (#2759).
    let id = match open_gate(
        &id,
        attachment.as_deref(),
        manager.repositories().session.as_ref(),
    )
    .await
    {
        Ok(id) => id,
        Err(refusal) => return Ok(refusal),
    };

    match crate::services::AgentService::send_message_to_session_with_attachments_and_tier(
        &manager,
        &id,
        body.content,
        // Wrap the validated array back into the JSON Value that
        // `Message.attachments` stores (#3850 G1.1).
        body.attachments.map(serde_json::Value::Array),
        body.source.or(Some(MessageSource::Api)),
        false,
        // #3859: omitted/null keeps the #3813 non-intrusive Tier 1 default.
        body.tier
            .unwrap_or(crate::models::pending::PendingTier::Idle),
    )
    .await
    {
        Ok(response) => Ok(warp::reply::with_status(
            warp::reply::json(&SendMessageResponse {
                id: response.message_id,
                status: response.status,
            }),
            StatusCode::OK,
        )),
        Err(error) if error.contains("Session not found:") => Ok(warp::reply::with_status(
            warp::reply::json(&ErrorResponse { error }),
            StatusCode::NOT_FOUND,
        )),
        Err(error) => Ok(warp::reply::with_status(
            warp::reply::json(&ErrorResponse {
                error: format!("Failed to process message: {}", error),
            }),
            StatusCode::INTERNAL_SERVER_ERROR,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_messages_limit_defaults_to_50_and_accepts_bounds() {
        assert_eq!(resolve_messages_limit(None), Ok(50));
        assert_eq!(resolve_messages_limit(Some(1)), Ok(1));
        assert_eq!(resolve_messages_limit(Some(500)), Ok(500));
        assert_eq!(resolve_messages_limit(Some(1000)), Ok(1000));
    }

    #[test]
    fn resolve_messages_limit_rejects_zero_and_values_above_1000() {
        let (status, err) = resolve_messages_limit(Some(0)).unwrap_err();
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(err.contains("between 1 and 1000"));

        let (status, err) = resolve_messages_limit(Some(1001)).unwrap_err();
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(err.contains("between 1 and 1000"));

        let (status, _) = resolve_messages_limit(Some(u64::MAX)).unwrap_err();
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    /// #3850 G1.2: `SendMessageRequest.attachments` is typed as a sequence,
    /// so the HTTP endpoint rejects non-array payloads at deserialization
    /// instead of persisting them onto `message.attachments` (the frontend
    /// maps over it unconditionally — AgentMessageBubble.tsx:277).
    #[test]
    fn send_message_request_attachments_accepts_arrays_and_rejects_non_arrays() {
        let ok: SendMessageRequest = serde_json::from_value(serde_json::json!({
            "content": "hi",
            "attachments": [{ "name": "a.png" }, { "name": "b.png" }],
        }))
        .expect("array attachments deserialize");
        assert_eq!(ok.attachments.as_ref().map(Vec::len), Some(2));
        // The handler wraps the validated array back into the stored Value.
        let stored = ok.attachments.map(serde_json::Value::Array).unwrap();
        assert!(stored.is_array());

        let none: SendMessageRequest =
            serde_json::from_value(serde_json::json!({ "content": "hi" }))
                .expect("missing attachments deserialize");
        assert!(none.attachments.is_none());

        let empty: SendMessageRequest = serde_json::from_value(serde_json::json!({
            "content": "hi",
            "attachments": [],
        }))
        .expect("empty array deserializes");
        assert_eq!(empty.attachments.as_ref().map(Vec::len), Some(0));

        for bad in [
            serde_json::json!("not-an-array"),
            serde_json::json!(42),
            serde_json::json!({ "name": "a.png" }),
        ] {
            let result = serde_json::from_value::<SendMessageRequest>(serde_json::json!({
                "content": "hi",
                "attachments": bad,
            }));
            assert!(
                result.is_err(),
                "non-array attachments must be rejected, got {result:?}"
            );
        }
    }

    /// #3859: `SendMessageRequest.tier` accepts `"idle"` / `"immediate"`
    /// (and omitted / `null`), and rejects anything else at deserialization —
    /// the warp JSON extractor turns that into HTTP 400.
    #[test]
    fn send_message_request_tier_accepts_valid_values_and_rejects_invalid() {
        let omitted: SendMessageRequest =
            serde_json::from_value(serde_json::json!({ "content": "hi" }))
                .expect("omitted tier deserializes");
        assert!(omitted.tier.is_none());

        let null: SendMessageRequest = serde_json::from_value(serde_json::json!({
            "content": "hi",
            "tier": null,
        }))
        .expect("null tier deserializes");
        assert!(null.tier.is_none());

        let idle: SendMessageRequest = serde_json::from_value(serde_json::json!({
            "content": "hi",
            "tier": "idle",
        }))
        .expect("\"idle\" deserializes");
        assert_eq!(idle.tier, Some(crate::models::pending::PendingTier::Idle));

        let immediate: SendMessageRequest = serde_json::from_value(serde_json::json!({
            "content": "hi",
            "tier": "immediate",
        }))
        .expect("\"immediate\" deserializes");
        assert_eq!(
            immediate.tier,
            Some(crate::models::pending::PendingTier::Immediate)
        );

        for bad in [
            serde_json::json!("urgent"),
            serde_json::json!(2),
            serde_json::json!(true),
        ] {
            let result = serde_json::from_value::<SendMessageRequest>(serde_json::json!({
                "content": "hi",
                "tier": bad,
            }));
            assert!(
                result.is_err(),
                "invalid tier {bad:?} must be rejected, got {result:?}"
            );
        }
    }
}
