//! The provider trait and the OpenAI-compatible providers.
//!
//! The trait's default methods are the OpenAI-compatible behaviour. A provider
//! that speaks the same API overrides only what differs, as the frontend's
//! `FireworksService` and `OpenRouterService` extend `OpenAIService`.

use crate::anthropic::Anthropic;
use crate::error::{ErrorKind, LlmError};
use crate::gemini::Gemini;
use crate::openai;
use crate::stream::{OpenAiStream, StreamParser};
use crate::types::{ChatRequest, ThinkingEffort};
use serde_json::{json, Value};

/// Where and how to reach the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// Base URL up to and including the API version, for example
    /// `https://api.openai.com/v1` or `http://127.0.0.1:8000/v1`.
    pub base_url: String,
    /// Sent as a bearer token when present. Local servers often need none.
    pub api_key: Option<String>,
}

/// One LLM provider.
pub trait ChatProvider: Send + Sync {
    fn endpoint(&self) -> &Endpoint;

    /// Where a chat call for `model` (as [`Self::model_id`] gives it) is posted.
    fn request_url(&self, _model: &str) -> String {
        format!(
            "{}/chat/completions",
            self.endpoint().base_url.trim_end_matches('/')
        )
    }

    /// The header that carries `api_key`.
    fn auth_header(&self, api_key: &str) -> (&'static str, String) {
        ("authorization", format!("Bearer {api_key}"))
    }

    /// Headers sent with every call, besides auth and content type.
    fn extra_headers(&self) -> &[(&'static str, &'static str)] {
        &[]
    }

    /// The model id as this provider expects it.
    fn model_id(&self, model: &str) -> String {
        model.to_string()
    }

    /// Adds the provider's reasoning parameters for `effort` to `body`.
    /// `auto` is sent as `medium`, as in the GUI.
    fn apply_thinking_effort(&self, body: &mut Value, effort: ThinkingEffort) {
        let level = match effort {
            ThinkingEffort::Off => return,
            ThinkingEffort::Low => "low",
            ThinkingEffort::Medium | ThinkingEffort::Auto => "medium",
            ThinkingEffort::High => "high",
            ThinkingEffort::Xhigh => "xhigh",
            ThinkingEffort::Max => "max",
        };
        body["reasoning_effort"] = json!(level);
    }

    /// A prompt-cache key for `body`, when the provider supports one.
    fn prompt_cache_key(&self, _request: &ChatRequest, _body: &Value) -> Option<String> {
        None
    }

    /// The request body for `request`.
    fn build_body(&self, request: &ChatRequest) -> Value {
        let mut body = openai::request_body(&self.model_id(&request.model), request);
        self.apply_thinking_effort(&mut body, request.thinking_effort);
        if let Some(key) = self.prompt_cache_key(request, &body) {
            body["prompt_cache_key"] = json!(key);
        }
        body
    }

    /// A fresh parser for one response stream.
    fn stream_parser(&self) -> Box<dyn StreamParser> {
        Box::<OpenAiStream>::default()
    }

    /// The error for an HTTP response that was not a success.
    fn http_error(&self, status: u16, body: &str) -> LlmError {
        let mut error = LlmError::from_http_status(status, body);
        if is_context_overflow(&error, body) {
            // A context overflow will not fit later either: step the
            // compaction ladder instead of retrying (#3377).
            error.kind = ErrorKind::ContextOverflow;
        }
        if is_spending_cap(&error, body) {
            // A used-up cap stays used up for the rest of the period: the
            // kind says it, so no caller retries on the message text
            // (#3380).
            error.kind = ErrorKind::SpendingCap;
        }
        error
    }

    /// A body to send once more after `error` rejected `body`, or `None` when
    /// no change can fix the error.
    ///
    /// The default covers OpenAI shape A and llama.cpp shape B effort
    /// rejections (#3256, #3275): `xhigh` and `max` first retry as `high`
    /// (they are OpenAI levels some servers do not accept); any other
    /// rejected value drops `reasoning_effort`, so the server answers with
    /// its model default. Nothing else changes. The client walks the result
    /// while it keeps getting rejected, so each step is sent at most once.
    fn body_after_error(&self, body: &Value, error: &LlmError) -> Option<Value> {
        if !is_effort_rejection(error) {
            return None;
        }
        let mut retry = body.clone();
        let object = retry.as_object_mut()?;
        match object.get("reasoning_effort")?.as_str()? {
            "xhigh" | "max" => {
                object.insert("reasoning_effort".to_string(), json!("high"));
            }
            _ => {
                object.remove("reasoning_effort")?;
            }
        }
        Some(retry)
    }
}

/// True when `error` is an effort rejection per the detection contract (#3256).
///
/// Shape A (OpenAI): HTTP 400, string `code` `unsupported_value`, and `param`
/// `reasoning_effort` or `reasoning.effort`.
/// Shape B (llama.cpp): HTTP 400, `type` `invalid_request_error`, and a
/// message that starts with `reasoning_effort "` and contains
/// `is not supported by the chat template`. Matched on the parsed body
/// fields, never on the wrapped client message.
pub fn is_effort_rejection(error: &LlmError) -> bool {
    if error.status != Some(400) {
        return false;
    }
    let Some(provider) = error.provider_error.as_ref() else {
        return false;
    };
    let shape_a = provider.code.as_deref() == Some("unsupported_value")
        && matches!(
            provider.param.as_deref(),
            Some("reasoning_effort") | Some("reasoning.effort")
        );
    let shape_b = provider.error_type.as_deref() == Some("invalid_request_error")
        && provider.message.as_deref().is_some_and(|message| {
            message.starts_with("reasoning_effort \"")
                && message.contains("is not supported by the chat template")
        });
    shape_a || shape_b
}

/// True when the provider rejected the request because the prompt does not fit
/// the context window (#3377, media-overflow extension #3855). Same detection
/// contract as [`is_effort_rejection`]: matched on the parsed body fields and
/// the raw body, never on the wrapped client message.
///
/// Shapes:
/// - HTTP 413: always — the outbound body, media included, exceeded what the
///   provider accepts, so reactive recovery (compaction / media drop) is the
///   only way forward (#3855).
/// - HTTP 400 with `type` `exceed_context_size_error` (llama.cpp), the string
///   `code` `context_length_exceeded` (OpenAI), or a message — the parsed
///   provider message, or the raw body when nothing parsed — that contains
///   `exceeds the available context size`, `maximum context length`,
///   `prompt is too long` (Anthropic and others), or a media-overflow phrase:
///   `too many images`, `maximum number of images`, `limit-mm-per-prompt`
///   (vLLM image-count cap), or `at most` together with `images`.
pub fn is_context_overflow(error: &LlmError, body: &str) -> bool {
    if !matches!(error.status, Some(400) | Some(413)) {
        return false;
    }
    // #3855: 413 is a payload-size rejection — media-heavy prompts included —
    // so it always maps to context overflow for reactive recovery.
    if error.status == Some(413) {
        return true;
    }
    if let Some(provider) = error.provider_error.as_ref() {
        if provider.error_type.as_deref() == Some("exceed_context_size_error")
            || provider.code.as_deref() == Some("context_length_exceeded")
        {
            return true;
        }
    }
    let text = error
        .provider_error
        .as_ref()
        .and_then(|provider| provider.message.as_deref())
        .unwrap_or(body)
        .to_lowercase();
    text.contains("exceeds the available context size")
        || text.contains("maximum context length")
        || text.contains("prompt is too long")
        || text.contains("too many images")
        || text.contains("maximum number of images")
        || text.contains("limit-mm-per-prompt")
        || (text.contains("at most") && text.contains("images"))
}

/// True when the provider refused the request because the account's spending
/// cap is used up (#3380). Same detection contract as [`is_context_overflow`]:
/// HTTP 429, matched on the raw body, never on the wrapped client message.
///
/// Shape: the body contains `spending cap`, or `RESOURCE_EXHAUSTED` (Gemini)
/// together with `spending`.
pub fn is_spending_cap(error: &LlmError, body: &str) -> bool {
    if error.status != Some(429) {
        return false;
    }
    let lower = body.to_lowercase();
    lower.contains("spending cap")
        || (body.contains("RESOURCE_EXHAUSTED") && lower.contains("spending"))
}

/// The built-in `openai` provider: OpenAI or a server at its Base URL setting.
#[derive(Debug, Clone)]
pub struct OpenAi {
    pub endpoint: Endpoint,
}

const OPENAI_HOST: &str = "api.openai.com";

impl ChatProvider for OpenAi {
    fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Only the official endpoint gets a key; other servers may reject the
    /// field. Same key shape as the GUI's automatic key.
    fn prompt_cache_key(&self, request: &ChatRequest, body: &Value) -> Option<String> {
        let official = reqwest::Url::parse(&self.endpoint.base_url)
            .is_ok_and(|url| url.host_str() == Some(OPENAI_HOST));
        let system_prompt = request.system_prompt.as_deref().unwrap_or_default();
        if !official || (system_prompt.is_empty() && request.tools.is_empty()) {
            return None;
        }
        let tools = body.get("tools").cloned().unwrap_or_else(|| json!([]));
        Some(format!(
            "chat:{}:{}:{}",
            body["model"].as_str().unwrap_or_default(),
            openai::hash_key_part(system_prompt),
            openai::hash_key_part(&openai::stable_stringify(&tools)),
        ))
    }
}

/// A custom OpenAI-compatible provider from Settings (`custom:<id>`), for
/// example vLLM or LM Studio. Uses every default.
#[derive(Debug, Clone)]
pub struct CustomOpenAi {
    pub endpoint: Endpoint,
}

impl ChatProvider for CustomOpenAi {
    fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }
}

/// Fireworks AI: model ids live under `accounts/fireworks/models/`.
#[derive(Debug, Clone)]
pub struct Fireworks {
    pub endpoint: Endpoint,
}

const FIREWORKS_MODEL_PREFIX: &str = "accounts/fireworks/models/";

impl ChatProvider for Fireworks {
    fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    fn model_id(&self, model: &str) -> String {
        if model.starts_with(FIREWORKS_MODEL_PREFIX) {
            model.to_string()
        } else {
            format!("{FIREWORKS_MODEL_PREFIX}{model}")
        }
    }
}

/// OpenRouter: sends the attribution headers OpenRouter recommends.
#[derive(Debug, Clone)]
pub struct OpenRouter {
    pub endpoint: Endpoint,
}

impl ChatProvider for OpenRouter {
    fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    fn extra_headers(&self) -> &[(&'static str, &'static str)] {
        &[
            ("HTTP-Referer", "https://github.com/fritzprix/libr-agent"),
            ("X-Title", "LibrAgent"),
        ]
    }
}

/// Groq: asks for reasoning to come back parsed, as the GUI does.
#[derive(Debug, Clone)]
pub struct Groq {
    pub endpoint: Endpoint,
}

impl ChatProvider for Groq {
    fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    fn apply_thinking_effort(&self, body: &mut Value, effort: ThinkingEffort) {
        if effort != ThinkingEffort::Off {
            body["reasoning_format"] = json!("parsed");
        }
    }
}

/// Cerebras: plain OpenAI-compatible. Uses every default.
#[derive(Debug, Clone)]
pub struct Cerebras {
    pub endpoint: Endpoint,
}

impl ChatProvider for Cerebras {
    fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }
}

/// Ollama through its OpenAI-compatible API. Its Base URL is the server root
/// (for example `http://127.0.0.1:11434`), as in the Settings screen.
///
/// The GUI uses the native `/api/chat`. Differences on this path:
/// - Output limit: `/v1` takes `max_tokens` (the GUI's `num_predict`), and the
///   GUI's default of 4096 is kept.
/// - `keep_alive`: `/v1` has no such field, so the server's own default
///   applies (5 minutes, the value the GUI sends, unless `OLLAMA_KEEP_ALIVE`
///   says otherwise).
/// - A model that rejects the effort level: the call is sent again without
///   it, see [`ChatProvider::body_after_error`].
#[derive(Debug, Clone)]
pub struct Ollama {
    pub endpoint: Endpoint,
}

/// The GUI's output limit when none is set (`config.maxTokens || 4096`).
const OLLAMA_DEFAULT_MAX_TOKENS: u32 = 4096;

impl ChatProvider for Ollama {
    fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    fn request_url(&self, _model: &str) -> String {
        format!(
            "{}/v1/chat/completions",
            self.endpoint.base_url.trim_end_matches('/')
        )
    }

    fn build_body(&self, request: &ChatRequest) -> Value {
        let mut body = openai::request_body(&self.model_id(&request.model), request);
        self.apply_thinking_effort(&mut body, request.thinking_effort);
        if let Some(object) = body.as_object_mut() {
            if request.disable_tool_use {
                // No reliable `tool_choice: none` here (spec §5.6, #3298):
                // omit the tool list so the summary stays plain text.
                object.remove("tools");
                object.remove("tool_choice");
            }
            object.remove("max_completion_tokens");
        }
        body["max_tokens"] = json!(request
            .max_tokens
            .filter(|tokens| *tokens > 0)
            .unwrap_or(OLLAMA_DEFAULT_MAX_TOKENS));
        body
    }

    /// Some models take no effort level (`think value "low" is not supported`).
    /// The GUI then sends `think: true`; `/v1` cannot say that, so the effort
    /// is left out and the model thinks as it does by default.
    fn body_after_error(&self, body: &Value, error: &LlmError) -> Option<Value> {
        let rejected_effort =
            error.message.contains("think value") && error.message.contains("is not supported");
        if !rejected_effort {
            return None;
        }
        let mut retry = body.clone();
        retry.as_object_mut()?.remove("reasoning_effort")?;
        Some(retry)
    }
}

const OPENAI_PROVIDER: &str = "openai";
const FIREWORKS_PROVIDER: &str = "fireworks";
const OPENROUTER_PROVIDER: &str = "openrouter";
const ANTHROPIC_PROVIDER: &str = "anthropic";
const GEMINI_PROVIDER: &str = "gemini";
const GROQ_PROVIDER: &str = "groq";
const CEREBRAS_PROVIDER: &str = "cerebras";
const OLLAMA_PROVIDER: &str = "ollama";
const CUSTOM_PROVIDER_PREFIX: &str = "custom:";
const OPENAI_DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
const FIREWORKS_BASE_URL: &str = "https://api.fireworks.ai/inference/v1";
const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";
const ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com/v1";
const GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
const GROQ_BASE_URL: &str = "https://api.groq.com/openai/v1";
const CEREBRAS_BASE_URL: &str = "https://api.cerebras.ai/v1";
const OLLAMA_BASE_URL: &str = "http://127.0.0.1:11434";

/// True for the providers that speak the OpenAI chat-completions API.
pub fn is_openai_compatible(provider: &str) -> bool {
    matches!(
        provider,
        OPENAI_PROVIDER
            | FIREWORKS_PROVIDER
            | OPENROUTER_PROVIDER
            | GROQ_PROVIDER
            | CEREBRAS_PROVIDER
            | OLLAMA_PROVIDER
    ) || provider
        .strip_prefix(CUSTOM_PROVIDER_PREFIX)
        .is_some_and(|id| !id.is_empty())
}

/// True for the providers this crate implements.
pub fn is_supported(provider: &str) -> bool {
    is_openai_compatible(provider) || matches!(provider, ANTHROPIC_PROVIDER | GEMINI_PROVIDER)
}

/// The provider `provider` talking to `endpoint`, or `None` for a provider
/// this crate does not implement.
pub fn provider_with_endpoint(provider: &str, endpoint: Endpoint) -> Option<Box<dyn ChatProvider>> {
    if !is_supported(provider) {
        return None;
    }
    Some(match provider {
        OPENAI_PROVIDER => Box::new(OpenAi { endpoint }),
        FIREWORKS_PROVIDER => Box::new(Fireworks { endpoint }),
        OPENROUTER_PROVIDER => Box::new(OpenRouter { endpoint }),
        GROQ_PROVIDER => Box::new(Groq { endpoint }),
        CEREBRAS_PROVIDER => Box::new(Cerebras { endpoint }),
        OLLAMA_PROVIDER => Box::new(Ollama { endpoint }),
        ANTHROPIC_PROVIDER => Box::new(Anthropic { endpoint }),
        GEMINI_PROVIDER => Box::new(Gemini { endpoint }),
        _ => Box::new(CustomOpenAi { endpoint }),
    })
}

/// The URL a built-in provider talks to unless Settings gives another.
fn default_base_url(provider: &str) -> Option<&'static str> {
    Some(match provider {
        OPENAI_PROVIDER => OPENAI_DEFAULT_BASE_URL,
        FIREWORKS_PROVIDER => FIREWORKS_BASE_URL,
        OPENROUTER_PROVIDER => OPENROUTER_BASE_URL,
        ANTHROPIC_PROVIDER => ANTHROPIC_BASE_URL,
        GEMINI_PROVIDER => GEMINI_BASE_URL,
        GROQ_PROVIDER => GROQ_BASE_URL,
        CEREBRAS_PROVIDER => CEREBRAS_BASE_URL,
        OLLAMA_PROVIDER => OLLAMA_BASE_URL,
        _ => return None,
    })
}

/// Builds `provider` from the `serviceConfigs` and `customProviders` settings
/// values, the same data the frontend reads.
///
/// A built-in provider uses the `baseUrl` of its `serviceConfigs` entry when
/// that is set, and its own default URL otherwise. A custom provider needs its
/// own `baseUrl`.
pub fn resolve_provider(
    provider: &str,
    service_configs: Option<&Value>,
    custom_providers: Option<&Value>,
) -> Result<Box<dyn ChatProvider>, String> {
    let non_empty = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };

    let endpoint = if let Some(id) = provider.strip_prefix(CUSTOM_PROVIDER_PREFIX) {
        let entry = custom_providers
            .and_then(Value::as_array)
            .and_then(|providers| {
                providers
                    .iter()
                    .find(|entry| entry.get("id").and_then(Value::as_str) == Some(id))
            })
            .ok_or_else(|| format!("Custom provider '{provider}' is not in Settings"))?;
        let base_url = non_empty(entry.get("baseUrl"))
            .ok_or_else(|| format!("Custom provider '{provider}' has no base URL"))?;
        Endpoint {
            base_url,
            api_key: non_empty(entry.get("apiKey")),
        }
    } else {
        let config = service_configs.and_then(|configs| configs.get(provider));
        let default_url = default_base_url(provider)
            .ok_or_else(|| format!("Provider '{provider}' is not supported"))?;
        let base_url = non_empty(config.and_then(|config| config.get("baseUrl")))
            .unwrap_or_else(|| default_url.to_string());
        Endpoint {
            base_url,
            api_key: non_empty(config.and_then(|config| config.get("apiKey"))),
        }
    };

    provider_with_endpoint(provider, endpoint)
        .ok_or_else(|| format!("Provider '{provider}' is not supported"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ChatMessage, ContentPart, Role, ToolSpec};

    fn endpoint(base_url: &str) -> Endpoint {
        Endpoint {
            base_url: base_url.to_string(),
            api_key: None,
        }
    }

    fn request() -> ChatRequest {
        ChatRequest {
            model: "gpt-4.1".to_string(),
            system_prompt: Some("You are an agent.".to_string()),
            messages: vec![ChatMessage {
                role: Role::User,
                content: vec![ContentPart::Text("hi".to_string())],
                tool_calls: Vec::new(),
                tool_call_id: None,
                thinking: None,
                thinking_signature: None,
            }],
            tools: vec![ToolSpec {
                name: "t".to_string(),
                description: "d".to_string(),
                parameters: json!({ "type": "object" }),
            }],
            ..ChatRequest::default()
        }
    }

    #[test]
    fn openai_compatible_providers_are_recognised() {
        for provider in [
            "openai",
            "fireworks",
            "openrouter",
            "groq",
            "cerebras",
            "ollama",
            "custom:abc123",
        ] {
            assert!(is_openai_compatible(provider), "{provider}");
            assert!(is_supported(provider), "{provider}");
        }
        for provider in ["anthropic", "gemini"] {
            assert!(!is_openai_compatible(provider), "{provider}");
            assert!(is_supported(provider), "{provider}");
        }
        for provider in ["custom:", "mistral", ""] {
            assert!(!is_supported(provider), "{provider}");
        }
        assert!(provider_with_endpoint("mistral", endpoint("http://x")).is_none());
    }

    #[test]
    fn anthropic_and_gemini_use_their_fixed_urls_and_configured_keys() {
        let configs = json!({
            "anthropic": { "apiKey": "sk-ant-key" },
            "gemini": { "apiKey": "gm-key" },
        });
        let anthropic = resolve_provider("anthropic", Some(&configs), None).unwrap();
        assert_eq!(
            anthropic.request_url("claude-sonnet-4-5"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(anthropic.endpoint().api_key.as_deref(), Some("sk-ant-key"));
        assert_eq!(
            anthropic.auth_header("sk-ant-key"),
            ("x-api-key", "sk-ant-key".to_string())
        );

        let gemini = resolve_provider("gemini", Some(&configs), None).unwrap();
        assert_eq!(
            gemini.request_url("gemini-2.5-flash"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            gemini.auth_header("gm-key"),
            ("x-goog-api-key", "gm-key".to_string())
        );
    }

    #[test]
    fn openai_uses_its_service_config_and_falls_back_to_the_public_api() {
        let configs = json!({
            "openai": { "apiKey": "dummy-token-abcd", "baseUrl": "http://127.0.0.1:8000/v1" },
        });
        let provider = resolve_provider("openai", Some(&configs), None).unwrap();
        assert_eq!(
            provider.endpoint(),
            &Endpoint {
                base_url: "http://127.0.0.1:8000/v1".to_string(),
                api_key: Some("dummy-token-abcd".to_string()),
            }
        );
        let provider = resolve_provider("openai", None, None).unwrap();
        assert_eq!(provider.endpoint(), &endpoint(OPENAI_DEFAULT_BASE_URL));
    }

    #[test]
    fn fireworks_and_openrouter_use_their_default_urls_when_none_is_set() {
        let configs = json!({
            "fireworks": { "apiKey": "fw-key" },
            "openrouter": { "apiKey": "sk-or-key", "baseUrl": "  " },
        });
        let fireworks = resolve_provider("fireworks", Some(&configs), None).unwrap();
        assert_eq!(fireworks.endpoint().base_url, FIREWORKS_BASE_URL);
        assert_eq!(fireworks.endpoint().api_key.as_deref(), Some("fw-key"));
        let openrouter = resolve_provider("openrouter", Some(&configs), None).unwrap();
        assert_eq!(
            openrouter.request_url("m"),
            "https://openrouter.ai/api/v1/chat/completions"
        );
    }

    #[test]
    fn every_built_in_provider_honors_its_configured_base_url() {
        let default_urls = [
            ("openai", OPENAI_DEFAULT_BASE_URL),
            ("fireworks", FIREWORKS_BASE_URL),
            ("openrouter", OPENROUTER_BASE_URL),
            ("anthropic", ANTHROPIC_BASE_URL),
            ("gemini", GEMINI_BASE_URL),
            ("groq", GROQ_BASE_URL),
            ("cerebras", CEREBRAS_BASE_URL),
            ("ollama", OLLAMA_BASE_URL),
        ];
        for (provider, default_url) in default_urls {
            let configs = json!({ provider: { "baseUrl": " http://proxy.local:9000/api " } });
            let overridden = resolve_provider(provider, Some(&configs), None).unwrap();
            assert_eq!(
                overridden.endpoint().base_url,
                "http://proxy.local:9000/api",
                "{provider}"
            );
            assert!(
                overridden
                    .request_url("m")
                    .starts_with("http://proxy.local:9000/api/"),
                "{provider}"
            );

            let unset = resolve_provider(provider, None, None).unwrap();
            assert_eq!(unset.endpoint().base_url, default_url, "{provider}");
        }
    }

    #[test]
    fn groq_cerebras_and_ollama_speak_chat_completions() {
        let groq = resolve_provider("groq", None, None).unwrap();
        assert_eq!(
            groq.request_url("m"),
            "https://api.groq.com/openai/v1/chat/completions"
        );
        let cerebras = resolve_provider("cerebras", None, None).unwrap();
        assert_eq!(
            cerebras.request_url("m"),
            "https://api.cerebras.ai/v1/chat/completions"
        );
        // Ollama's Base URL is the server root, as in the GUI.
        let ollama = resolve_provider("ollama", None, None).unwrap();
        assert_eq!(
            ollama.request_url("llama3.1"),
            "http://127.0.0.1:11434/v1/chat/completions"
        );
        let configs = json!({ "ollama": { "baseUrl": "http://nas.local:11434/" } });
        let remote = resolve_provider("ollama", Some(&configs), None).unwrap();
        assert_eq!(
            remote.request_url("llama3.1"),
            "http://nas.local:11434/v1/chat/completions"
        );
        // No key is needed for a local server.
        assert_eq!(remote.endpoint().api_key, None);
    }

    #[test]
    fn groq_asks_for_parsed_reasoning_and_the_others_send_an_effort() {
        let body = |provider: &str, effort| {
            resolve_provider(provider, None, None)
                .unwrap()
                .build_body(&ChatRequest {
                    thinking_effort: effort,
                    ..ChatRequest::default()
                })
        };
        let groq = body("groq", ThinkingEffort::High);
        assert_eq!(groq["reasoning_format"], "parsed");
        assert!(groq.get("reasoning_effort").is_none());
        assert!(body("groq", ThinkingEffort::Off)
            .get("reasoning_format")
            .is_none());
        for provider in ["cerebras", "ollama"] {
            assert_eq!(
                body(provider, ThinkingEffort::Low)["reasoning_effort"],
                "low",
                "{provider}"
            );
        }
    }

    #[test]
    fn ollama_sends_the_output_limit_as_max_tokens_with_the_guis_default() {
        let ollama = resolve_provider("ollama", None, None).unwrap();
        let body = ollama.build_body(&ChatRequest::default());
        assert_eq!(body["max_tokens"], 4096);
        assert!(body.get("max_completion_tokens").is_none());

        let body = ollama.build_body(&ChatRequest {
            max_tokens: Some(1024),
            ..ChatRequest::default()
        });
        assert_eq!(body["max_tokens"], 1024);
        assert!(body.get("max_completion_tokens").is_none());
    }

    #[test]
    fn ollama_omits_the_tool_list_when_tool_use_is_disabled() {
        // #3298, spec §5.6: Ollama has no reliable `tool_choice: none`, so a
        // compaction request omits the tools instead of sending them.
        let ollama = resolve_provider("ollama", None, None).unwrap();
        let tools = || {
            vec![ToolSpec {
                name: "t".to_string(),
                description: "d".to_string(),
                parameters: json!({ "type": "object" }),
            }]
        };
        let body = ollama.build_body(&ChatRequest {
            tools: tools(),
            disable_tool_use: true,
            ..ChatRequest::default()
        });
        assert!(body.get("tools").is_none());
        assert!(body.get("tool_choice").is_none());
        // Without the flag the declarations and `auto` stay.
        let enabled = ollama.build_body(&ChatRequest {
            tools: tools(),
            ..ChatRequest::default()
        });
        assert_eq!(enabled["tool_choice"], "auto");
        assert_eq!(enabled["tools"].as_array().map(Vec::len), Some(1));
    }

    #[test]
    fn ollama_drops_a_rejected_effort_level_and_nothing_else() {
        let ollama = resolve_provider("ollama", None, None).unwrap();
        let body = ollama.build_body(&ChatRequest {
            thinking_effort: ThinkingEffort::High,
            ..ChatRequest::default()
        });
        assert_eq!(body["reasoning_effort"], "high");

        // The message Ollama gives, as the GUI matches it.
        let rejected = LlmError::from_http_status(
            400,
            r#"{"error":{"message":"think value \"high\" is not supported for this model"}}"#,
        );
        let retry = ollama.body_after_error(&body, &rejected).expect("a retry");
        let mut expected = body.clone();
        expected.as_object_mut().unwrap().remove("reasoning_effort");
        assert_eq!(retry, expected);

        // Other errors, or a body with no effort, are not helped by a retry.
        let other = LlmError::from_http_status(400, "model not found");
        assert!(ollama.body_after_error(&body, &other).is_none());
        assert!(ollama.body_after_error(&retry, &rejected).is_none());
        let groq = resolve_provider("groq", None, None).unwrap();
        assert!(groq.body_after_error(&body, &rejected).is_none());
    }

    #[test]
    fn a_custom_provider_needs_its_settings_entry_and_a_base_url() {
        let providers = json!([
            { "id": "lmstudio", "name": "LM Studio", "baseUrl": "http://localhost:1234/v1/" },
            { "id": "broken", "name": "No URL", "baseUrl": "  " },
        ]);

        let provider = resolve_provider("custom:lmstudio", None, Some(&providers)).unwrap();
        assert_eq!(
            provider.request_url("m"),
            "http://localhost:1234/v1/chat/completions"
        );
        assert_eq!(
            provider.auth_header("k"),
            ("authorization", "Bearer k".to_string())
        );
        let error = |id: &str| resolve_provider(id, None, Some(&providers)).err().unwrap();
        assert!(error("custom:broken").contains("no base URL"));
        assert!(error("custom:missing").contains("not in Settings"));
        assert!(error("mistral").contains("not supported"));
    }

    #[test]
    fn thinking_effort_maps_to_reasoning_effort_and_auto_is_medium() {
        let provider = CustomOpenAi {
            endpoint: endpoint("http://localhost:1234/v1"),
        };
        let effort = |effort| {
            let body = provider.build_body(&ChatRequest {
                thinking_effort: effort,
                ..ChatRequest::default()
            });
            body.get("reasoning_effort").cloned()
        };
        assert_eq!(effort(ThinkingEffort::Off), None);
        assert_eq!(effort(ThinkingEffort::Low), Some(json!("low")));
        assert_eq!(effort(ThinkingEffort::Auto), Some(json!("medium")));
        assert_eq!(effort(ThinkingEffort::High), Some(json!("high")));
        assert_eq!(effort(ThinkingEffort::Xhigh), Some(json!("xhigh")));
        assert_eq!(effort(ThinkingEffort::Max), Some(json!("max")));
    }

    #[test]
    fn fireworks_prefixes_bare_model_ids_once() {
        let provider = Fireworks {
            endpoint: endpoint(FIREWORKS_BASE_URL),
        };
        assert_eq!(
            provider.model_id("llama-v3p1-70b-instruct"),
            "accounts/fireworks/models/llama-v3p1-70b-instruct"
        );
        assert_eq!(
            provider.model_id("accounts/fireworks/models/qwen3"),
            "accounts/fireworks/models/qwen3"
        );
        let body = provider.build_body(&ChatRequest {
            model: "qwen3".to_string(),
            ..ChatRequest::default()
        });
        assert_eq!(body["model"], "accounts/fireworks/models/qwen3");
    }

    #[test]
    fn only_the_official_openai_endpoint_gets_a_stable_prompt_cache_key() {
        let official = OpenAi {
            endpoint: endpoint(OPENAI_DEFAULT_BASE_URL),
        };
        let first = official.build_body(&request());
        let key = first["prompt_cache_key"].as_str().expect("a cache key");
        assert!(key.starts_with("chat:gpt-4.1:"), "{key}");
        // The history is not part of the key, so it survives new turns.
        let mut longer = request();
        longer.messages.push(longer.messages[0].clone());
        assert_eq!(official.build_body(&longer)["prompt_cache_key"], key);

        // Nothing to cache without a system prompt or tools.
        let bare = official.build_body(&ChatRequest::default());
        assert!(bare.get("prompt_cache_key").is_none());

        // A self-hosted server behind the `openai` provider may reject the field.
        let local = OpenAi {
            endpoint: endpoint("http://127.0.0.1:8000/v1"),
        };
        assert!(local
            .build_body(&request())
            .get("prompt_cache_key")
            .is_none());
    }

    #[test]
    fn a_tool_use_disabled_request_keeps_the_prompt_cache_key() {
        // #3298: a compaction call keeps the parent's tools and only
        // disables calling, so the cache routing key (model + system +
        // tools) must not change.
        let official = OpenAi {
            endpoint: endpoint(OPENAI_DEFAULT_BASE_URL),
        };
        let normal = official.build_body(&request());
        let mut compaction = request();
        compaction.disable_tool_use = true;
        let summary = official.build_body(&compaction);
        assert_eq!(summary["prompt_cache_key"], normal["prompt_cache_key"]);
        assert_eq!(summary["tools"], normal["tools"]);
        // The only difference is how calling is disabled.
        assert_eq!(normal["tool_choice"], "auto");
        assert_eq!(summary["tool_choice"], "none");
    }

    #[test]
    fn openrouter_adds_its_attribution_headers() {
        let provider = OpenRouter {
            endpoint: endpoint(OPENROUTER_BASE_URL),
        };
        assert!(provider.extra_headers().contains(&("X-Title", "LibrAgent")));
        assert!(CustomOpenAi {
            endpoint: endpoint("http://x")
        }
        .extra_headers()
        .is_empty());
    }
}
