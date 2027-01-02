use crate::mcp::builtin::BuiltinMCPServer;
use crate::mcp::types::{MCPResult, ServiceContext};
use crate::mcp::MCPTool;
use async_trait::async_trait;
use handlebars::Handlebars;
use serde_json::Value;
use std::sync::{Arc, Mutex};

pub mod ask_user;
pub mod tools;

mod circuit_break;
mod report_result;

pub use circuit_break::CIRCUIT_BREAK_KIND_INVALID_TOOL_ARGS;

use circuit_break::CIRCUIT_BREAK_TEMPLATE;

#[derive(Debug)]
pub struct UiServer {
    handlebars: Arc<Mutex<Handlebars<'static>>>,
}

impl Default for UiServer {
    fn default() -> Self {
        Self::new()
    }
}

impl UiServer {
    pub fn new() -> Self {
        let mut handlebars = Handlebars::new();

        // Register templates
        handlebars
            .register_template_string("circuit-break", CIRCUIT_BREAK_TEMPLATE)
            .unwrap();

        Self {
            handlebars: Arc::new(Mutex::new(handlebars)),
        }
    }

    /// Renders the `ui__circuitBreak` card. `pub` only so integration tests
    /// can drive the exact production path (guard → card → resume, #2957
    /// G1.2); tool dispatch goes through `execute_tool`.
    pub fn circuit_break(&self, args: Value) -> Result<MCPResult, String> {
        circuit_break::circuit_break(&self.handlebars, args)
    }

    /// Builds the `ui__resumeCircuitBreak` tool result. `pub` only so
    /// integration tests can drive the exact production resume path (#2957
    /// G1.2); tool dispatch goes through `execute_tool`.
    pub fn resume_circuit_break(&self, args: Value) -> Result<MCPResult, String> {
        circuit_break::resume_circuit_break(args)
    }

    async fn ask_user(&self, args: Value, session_id: Option<String>) -> Result<MCPResult, String> {
        let (questions, warnings) = match ask_user::parse_ask_user_args(&args) {
            Ok(parsed) => parsed,
            Err(result) => return Ok(result),
        };
        let Some(session_id) = session_id else {
            return Ok(MCPResult::error("ui__askUser needs an agent session"));
        };
        let Some(manager) = crate::state::try_get_channel_dispatch_agent() else {
            return Ok(MCPResult::error(
                "User prompt requires the desktop UI runtime",
            ));
        };

        let payload = crate::agent::state::UserPromptPayload::Question {
            questions: questions.clone(),
        };
        match manager.request_user_prompt(&session_id, payload).await {
            Ok(outcome) => Ok(ask_user::ask_user_outcome_result(
                &questions, &outcome, &warnings,
            )),
            Err(message) => Ok(MCPResult::error(&message)),
        }
    }

    async fn report_result(
        &self,
        args: Value,
        session_id: Option<String>,
    ) -> Result<MCPResult, String> {
        report_result::report_result(args, session_id).await
    }
}

fn non_empty_string_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

pub const NAME: &str = "ui";

#[async_trait]
impl BuiltinMCPServer for UiServer {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> &str {
        "UI tools: askUser to ask the user questions and wait for the answers; reportResult for the final deliverable with acceptance criteria and verification proof when nothing remains to do."
    }

    async fn get_service_context(&self, _options: Option<&Value>) -> ServiceContext {
        ServiceContext::new(String::new())
    }

    fn tools(&self) -> Vec<MCPTool> {
        tools::all_tools()
    }

    async fn call_tool(
        &self,
        tool_name: &str,
        args: Value,
        _session_id: Option<String>,
    ) -> Result<MCPResult, String> {
        match tool_name {
            "circuitBreak" => self.circuit_break(args),
            "resumeCircuitBreak" => self.resume_circuit_break(args),
            "askUser" => self.ask_user(args, _session_id).await,
            "reportResult" => self.report_result(args, _session_id).await,
            _ => Err(format!("Unknown tool: {}", tool_name)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::events::AgentEvent;
    use crate::agent::lifecycle::creation::test_support::{
        init_isolated_test_env, RecordingEventDispatcher,
    };
    use crate::agent::session_manager::pending_user_prompt_in;
    use crate::agent::state::{build_test_session, UserPromptAnswer, UserPromptPayload};
    use crate::agent::AgentSessionManager;
    use crate::repositories::{InMemorySessionRepository, SessionRepository};

    /// #3346: a `ui__askUser` call reaches `request_user_prompt` and leaves a
    /// pending prompt. The "is a host running" signal is the channel dispatch
    /// agent slot; no global Tauri app handle is registered here at all.
    #[tokio::test]
    async fn ask_user_reaches_request_user_prompt_and_leaves_pending_prompt() {
        let _lock = crate::state::lock_test_global_state().await;
        let env = init_isolated_test_env().await;

        let session_repo: Arc<dyn SessionRepository> = Arc::new(InMemorySessionRepository::new());
        let events = Arc::new(RecordingEventDispatcher::default());
        let manager =
            AgentSessionManager::new(events.clone(), env.proxy_manager.clone(), session_repo);

        let session_id = "ask-user-pending-3346".to_string();
        manager
            .active_sessions()
            .write()
            .await
            .insert(session_id.clone(), build_test_session(&session_id));
        // Force-set, not the set-once production initializer: under filtered
        // runs (e.g. `--lib user_prompt`) an earlier test may already have
        // bound the slot, and a no-op init would dispatch this call to the
        // foreign manager (#3884). Holds `lock_test_global_state`.
        crate::state::force_set_channel_dispatch_agent(manager.clone());

        let server = UiServer::new();
        let tool_session_id = session_id.clone();
        let tool = tokio::spawn(async move {
            server
                .call_tool(
                    "askUser",
                    serde_json::json!({
                        "questions": [{ "id": "q1", "question": "Proceed?" }]
                    }),
                    Some(tool_session_id),
                )
                .await
        });

        // The prompt must show up as pending while the tool call waits.
        let summary = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(summary) = pending_user_prompt_in(&manager, &session_id).await {
                    break summary;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("a pending user prompt must appear while ui__askUser waits");
        assert!(!summary.request_id.is_empty());
        assert!(matches!(
            summary.payload,
            UserPromptPayload::Question { questions } if questions.len() == 1
        ));

        // Answering unblocks the waiting tool call. The frontend sends a JSON
        // object keyed by question id (#2543).
        manager
            .answer_user_prompt(
                &session_id,
                &summary.request_id,
                UserPromptAnswer::Question(r#"{"q1": "yes"}"#.to_string()),
            )
            .await
            .expect("answer must be delivered");

        let result = tool
            .await
            .expect("tool task must finish")
            .expect("call_tool must succeed");
        assert_ne!(
            result.is_error,
            Some(true),
            "answered prompt must not be a tool error"
        );

        // The slot is cleared and the request event went through the dispatcher.
        assert!(pending_user_prompt_in(&manager, &session_id)
            .await
            .is_none());
        assert!(events
            .agent_events
            .lock()
            .expect("agent_events lock")
            .iter()
            .any(|event| matches!(event, AgentEvent::UserPromptRequested { .. })));

        crate::state::reset_state();
    }
}
