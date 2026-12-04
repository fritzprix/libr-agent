use crate::mcp::builtin::BuiltinMCPServer;
use crate::mcp::types::{MCPResult, ServiceContext};
use crate::mcp::MCPTool;
use async_trait::async_trait;
use handlebars::Handlebars;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use tauri::Manager;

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
        let Some(manager) = crate::state::get_app_handle()
            .and_then(|handle| handle.try_state::<crate::agent::AgentSessionManager>())
            .map(|state| state.inner().clone())
        else {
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
