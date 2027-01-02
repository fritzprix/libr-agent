//! Errors of an LLM call and whether a retry can help.

use std::fmt;

/// What went wrong, as far as the caller needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The provider could not be reached, or the connection broke.
    Network,
    /// The provider rejected the credentials (HTTP 401 or 403).
    Authentication,
    /// The provider limited the request rate (HTTP 429).
    RateLimit,
    /// The account's spending cap is used up (HTTP 429). It stays used up for
    /// the rest of the period, so no retry can help (#3380).
    SpendingCap,
    /// The provider answered with an error, or a stream that could not be read.
    Service,
    /// The provider rejected the request because the prompt does not fit the
    /// context window. The same request cannot fit later (#3377).
    ContextOverflow,
    /// The provider did not answer in time.
    Timeout,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LlmError {
    pub kind: ErrorKind,
    /// Stable code for logs and the UI.
    pub code: &'static str,
    pub message: String,
    /// HTTP status, when the provider sent one.
    pub status: Option<u16>,
    /// The `error` object of a JSON error body, when the body carried one.
    /// Lets callers match provider fields instead of the wrapped message.
    /// Boxed to keep `LlmError` small in `Result` returns.
    pub provider_error: Option<Box<ProviderError>>,
}

/// Fields of the `error` object inside a provider's JSON error body.
///
/// `code` keeps only string codes; some servers put an integer there
/// (llama.cpp sends `400`), and those carry no matchable meaning.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderError {
    pub message: Option<String>,
    /// The `type` field, named here so it does not clash with `LlmError::code`.
    pub error_type: Option<String>,
    pub param: Option<String>,
    pub code: Option<String>,
}

impl ProviderError {
    /// The `error` object of `body`, when `body` is JSON with one.
    fn from_body(body: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(body).ok()?;
        let error = value.get("error")?;
        let text = |field: &str| {
            error
                .get(field)
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        };
        let parsed = Self {
            message: text("message"),
            error_type: text("type"),
            param: text("param"),
            code: text("code"),
        };
        (parsed.message.is_some()
            || parsed.error_type.is_some()
            || parsed.param.is_some()
            || parsed.code.is_some())
        .then_some(parsed)
    }
}

/// How much of an error body is kept for the user-facing message.
const ERROR_BODY_CHARS: usize = 600;

impl LlmError {
    pub fn new(kind: ErrorKind, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            code,
            message: message.into(),
            status: None,
            provider_error: None,
        }
    }

    /// The error for an HTTP response that was not a success.
    pub fn from_http_status(status: u16, body: &str) -> Self {
        let snippet: String = body.chars().take(ERROR_BODY_CHARS).collect();
        let message = format!("LLM provider returned HTTP {status}: {snippet}");
        let (kind, code) = match status {
            401 | 403 => (ErrorKind::Authentication, "RUST_EXECUTOR_AUTH"),
            429 => (ErrorKind::RateLimit, "RUST_EXECUTOR_RATE_LIMIT"),
            _ => (ErrorKind::Service, "RUST_EXECUTOR_HTTP"),
        };
        Self {
            status: Some(status),
            provider_error: ProviderError::from_body(body).map(Box::new),
            ..Self::new(kind, code, message)
        }
    }

    /// True when the same request may succeed later: network failures, server
    /// errors, and rate limits. Same rule as the GUI's retry policy.
    pub fn is_retryable(&self) -> bool {
        match self.kind {
            ErrorKind::Network => true,
            ErrorKind::RateLimit => true,
            // A used-up cap stays used up for the rest of the period, so
            // retrying cannot help (#3380).
            ErrorKind::SpendingCap => false,
            ErrorKind::Service => self.status.is_some_and(|status| status >= 500),
            ErrorKind::Authentication => false,
            // The request will not fit a smaller context later either.
            ErrorKind::ContextOverflow => false,
            // The provider may answer in time for the next request.
            ErrorKind::Timeout => true,
        }
    }
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for LlmError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{ChatProvider, CustomOpenAi, Endpoint};

    /// A provider that uses every trait default, including `http_error`.
    fn default_provider() -> CustomOpenAi {
        CustomOpenAi {
            endpoint: Endpoint {
                base_url: "http://127.0.0.1:1".to_string(),
                api_key: None,
            },
        }
    }

    #[test]
    fn http_statuses_are_classified() {
        let auth = LlmError::from_http_status(401, "bad key");
        assert_eq!(auth.kind, ErrorKind::Authentication);
        assert!(auth.message.contains("HTTP 401: bad key"));
        assert_eq!(
            LlmError::from_http_status(429, "").kind,
            ErrorKind::RateLimit
        );
        assert_eq!(LlmError::from_http_status(502, "").kind, ErrorKind::Service);
    }

    #[test]
    fn only_transient_failures_are_retried() {
        assert!(LlmError::new(ErrorKind::Network, "X", "down").is_retryable());
        assert!(LlmError::from_http_status(503, "").is_retryable());
        assert!(LlmError::from_http_status(429, "slow down").is_retryable());
        // The spending cap is its own kind now (#3380), classified in
        // `http_error`; a plain 429 stays retryable whatever the body says.
        assert!(!LlmError::new(ErrorKind::SpendingCap, "X", "cap used").is_retryable());
        assert!(!LlmError::from_http_status(400, "bad request").is_retryable());
        assert!(!LlmError::from_http_status(401, "").is_retryable());
        // A stream that broke after it started is not retried.
        assert!(!LlmError::new(ErrorKind::Service, "X", "malformed").is_retryable());
    }

    /// #3394: a request timeout is its own kind; the provider may answer in
    /// time for the next request, so it is retryable.
    #[test]
    fn a_timeout_is_retryable() {
        let error = LlmError::new(ErrorKind::Timeout, "RUST_EXECUTOR_TIMEOUT", "no answer");
        assert!(error.is_retryable());
    }

    #[test]
    fn a_long_error_body_is_cut() {
        let error = LlmError::from_http_status(500, &"x".repeat(5_000));
        assert!(error.message.len() < 700);
    }

    #[test]
    fn an_openai_error_body_exposes_its_fields() {
        let body = r#"{"error":{"message":"Unsupported value: 'medium' is not supported with the 'o1' model.","type":"invalid_request_error","param":"reasoning.effort","code":"unsupported_value"}}"#;
        let error = LlmError::from_http_status(400, body);
        let provider = error.provider_error.expect("fields are parsed");
        assert_eq!(provider.code.as_deref(), Some("unsupported_value"));
        assert_eq!(provider.param.as_deref(), Some("reasoning.effort"));
        assert_eq!(
            provider.error_type.as_deref(),
            Some("invalid_request_error")
        );
        assert!(provider
            .message
            .as_deref()
            .is_some_and(|m| m.starts_with("Unsupported value")));
    }

    #[test]
    fn an_integer_code_is_not_a_string_code() {
        let body = r#"{"error":{"message":"reasoning_effort \"medium\" is not supported by the chat template, supported levels: none, low","type":"invalid_request_error","code":400}}"#;
        let error = LlmError::from_http_status(400, body);
        let provider = error.provider_error.expect("fields are parsed");
        assert_eq!(provider.code, None);
        assert_eq!(
            provider.error_type.as_deref(),
            Some("invalid_request_error")
        );
    }

    #[test]
    fn a_plain_text_error_body_has_no_parsed_fields() {
        let error = LlmError::from_http_status(400, "bad request");
        assert_eq!(error.provider_error, None);
    }

    /// #3377: llama.cpp answers HTTP 400 with `type`
    /// `exceed_context_size_error` and an integer `code`.
    #[test]
    fn a_llama_cpp_context_overflow_is_classified_and_not_retryable() {
        let body = r#"{"error":{"code":400,"message":"request (518 tokens) exceeds the available context size (512 tokens), try increasing it","type":"exceed_context_size_error"}}"#;
        let error = default_provider().http_error(400, body);
        assert_eq!(error.kind, ErrorKind::ContextOverflow);
        assert!(!error.is_retryable());
    }

    /// #3377: OpenAI sends the string `code` `context_length_exceeded`.
    #[test]
    fn an_openai_context_length_exceeded_is_classified() {
        let body = r#"{"error":{"message":"This model's maximum context length is 8192 tokens. However, your messages resulted in 9000 tokens. Please reduce the length of the messages.","type":"invalid_request_error","code":"context_length_exceeded"}}"#;
        let error = default_provider().http_error(400, body);
        assert_eq!(error.kind, ErrorKind::ContextOverflow);
        assert!(!error.is_retryable());
    }

    /// #3377: Anthropic's "prompt is too long" matches no old recovery
    /// substring; the boundary rule catches it.
    #[test]
    fn an_anthropic_prompt_too_long_is_classified() {
        let body = r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 213418 tokens > 200000 maximum"}}"#;
        let error = default_provider().http_error(400, body);
        assert_eq!(error.kind, ErrorKind::ContextOverflow);
    }

    /// #3377: with no parsed body the raw body carries the wording, and a 413
    /// counts like a 400.
    #[test]
    fn an_overflow_wording_in_an_unparsed_body_is_classified() {
        let error = default_provider()
            .http_error(413, "upstream: request exceeds the available context size");
        assert_eq!(error.kind, ErrorKind::ContextOverflow);
    }

    /// #3855: any 413 is a payload-size rejection — media-heavy prompts
    /// included — so it maps to `ContextOverflow` even when the body carries
    /// no context wording at all.
    #[test]
    fn a_413_without_overflow_wording_is_classified() {
        let error = default_provider().http_error(413, "payload too large");
        assert_eq!(error.kind, ErrorKind::ContextOverflow);
        assert!(!error.is_retryable());
    }

    /// #3855: image-count rejections on HTTP 400 (vLLM's `limit-mm-per-prompt`
    /// cap, "too many images", "maximum number of images") map to
    /// `ContextOverflow` so the reactive media-drop / compaction ladder runs
    /// instead of a hard failure.
    #[test]
    fn media_count_rejections_are_classified_as_overflow() {
        let vllm = default_provider().http_error(
            400,
            r#"{"object":"error","message":"At most 10 images allowed per prompt (limit-mm-per-prompt.image=10)","type":"invalid_request_error","code":400}"#,
        );
        assert_eq!(vllm.kind, ErrorKind::ContextOverflow);
        let too_many = default_provider().http_error(400, "too many images in the request");
        assert_eq!(too_many.kind, ErrorKind::ContextOverflow);
        let maximum = default_provider().http_error(400, "maximum number of images exceeded");
        assert_eq!(maximum.kind, ErrorKind::ContextOverflow);
    }

    /// #3377 regression: an unrelated 400 stays a `Service` error.
    #[test]
    fn an_unrelated_400_stays_a_service_error() {
        // The effort-rejection body of `an_integer_code_is_not_a_string_code`.
        let body = r#"{"error":{"message":"reasoning_effort \"medium\" is not supported by the chat template, supported levels: none, low","type":"invalid_request_error","code":400}}"#;
        let error = default_provider().http_error(400, body);
        assert_eq!(error.kind, ErrorKind::Service);
    }

    /// #3377 regression: the status gates the rules — 401/429 keep their kind
    /// even when the body carries overflow wording.
    #[test]
    fn auth_and_rate_limit_kinds_survive_the_overflow_rules() {
        let auth = default_provider().http_error(401, "bad key");
        assert_eq!(auth.kind, ErrorKind::Authentication);
        let rate = default_provider().http_error(429, "slow down");
        assert_eq!(rate.kind, ErrorKind::RateLimit);
        let rate = default_provider().http_error(
            429,
            r#"{"error":{"message":"maximum context length exceeded"}}"#,
        );
        assert_eq!(rate.kind, ErrorKind::RateLimit);
    }

    /// #3380: the default `http_error` classifies a spending-cap 429 by kind,
    /// so no caller has to read the message text again. A plain 429 keeps the
    /// retryable `RateLimit` kind.
    #[test]
    fn a_spending_cap_429_is_classified_and_not_retryable() {
        let error =
            default_provider().http_error(429, "You exceeded your spending cap for this period.");
        assert_eq!(error.kind, ErrorKind::SpendingCap);
        assert!(!error.is_retryable());
        let rate = default_provider().http_error(429, "slow down");
        assert_eq!(rate.kind, ErrorKind::RateLimit);
        assert!(rate.is_retryable());
    }

    /// #3380: the Gemini shape — `RESOURCE_EXHAUSTED` in the raw body with the
    /// spending wording split from `cap` — is caught by the same rule.
    #[test]
    fn a_gemini_resource_exhausted_spending_429_is_classified() {
        let body = r#"{"error":{"code":429,"message":"Your spending limit has been reached.","status":"RESOURCE_EXHAUSTED"}}"#;
        let error = default_provider().http_error(429, body);
        assert_eq!(error.kind, ErrorKind::SpendingCap);
        assert!(!error.is_retryable());
    }
}
