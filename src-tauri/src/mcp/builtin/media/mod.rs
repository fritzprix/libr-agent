mod handlers;
mod tools;

// Re-export for browser screenshot, E2E window capture, and other modules
// without reaching into the private `handlers` module.
pub(crate) use handlers::persist_media_to_temp_file;
#[cfg(feature = "gui")]
pub use handlers::{encode_png_base64, encode_rgba_png};

use crate::mcp::builtin::BuiltinMCPServer;
use crate::mcp::types::{BuiltinServerMetadata, MCPResult, ServiceContext};
use crate::mcp::MCPTool;
use crate::session::SessionManager;
use async_trait::async_trait;
use serde_json::Value;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

pub const NAME: &str = "media";

/// Media MCP Server
///
/// Provides `seeContent`, `listenContent`, and `captureScreen` tools that fetch
/// image and audio content from web URLs or local workspace files, or capture
/// live desktop screens, and inject them directly into the LLM conversation as
/// multimodal content items.
///
/// Session-isolated: each session gets its own instance bound to the session
/// workspace directory, which is used to validate local file paths.
#[derive(Debug)]
pub struct MediaServer {
    session_id: String,
    session_manager: Arc<SessionManager>,
    /// Successful `seeContent` loads reserved for this session instance.
    see_content_successes: AtomicUsize,
}

impl MediaServer {
    /// Create a new `MediaServer` for the given session.
    pub fn new(session_id: String, session_manager: Arc<SessionManager>) -> Self {
        Self {
            session_id,
            session_manager,
            see_content_successes: AtomicUsize::new(0),
        }
    }

    /// Get tools statically (without an instance).
    pub fn tools_static() -> Vec<MCPTool> {
        tools::all_tools()
    }

    /// Get metadata statically.
    pub fn metadata_static() -> BuiltinServerMetadata {
        BuiltinServerMetadata {
            display_name: "Media".to_string(),
            description: "Fetch images/audio, capture screen, and manage MediaAssist host plugins"
                .to_string(),
            icon: None,
        }
    }
}

#[async_trait]
impl BuiltinMCPServer for MediaServer {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> &str {
        "Visual analysis (seeContent), speech/audio analysis (listenContent), or live screen capture into the agent context"
    }

    fn tools(&self) -> Vec<MCPTool> {
        Self::tools_static()
    }

    async fn call_tool(
        &self,
        tool_name: &str,
        args: Value,
        _session_id: Option<String>,
    ) -> Result<MCPResult, String> {
        let session_id = _session_id
            .clone()
            .unwrap_or_else(|| self.session_id.clone());
        let workspace_dir = self
            .session_manager
            .get_session_workspace_dir_by_id(&session_id);

        log::debug!(
            "Media server tool called: {} (workspace: {})",
            tool_name,
            workspace_dir.display()
        );

        match tool_name {
            "seeContent" => {
                handlers::handle_see_content(
                    args,
                    workspace_dir,
                    session_id,
                    &self.see_content_successes,
                )
                .await
            }
            "listenContent" => {
                handlers::handle_listen_content(args, workspace_dir, session_id).await
            }
            #[cfg(feature = "gui")]
            "captureScreen" => {
                handlers::handle_capture_screen(args, workspace_dir, session_id).await
            }
            "assistPluginStatus" => {
                handlers::handle_assist_plugin_status(
                    self.session_manager.get_base_data_dir(),
                    &session_id,
                )
                .await
            }
            "deployAssistPlugin" => {
                handlers::handle_deploy_assist_plugin(
                    args,
                    self.session_manager.get_base_data_dir(),
                    &session_id,
                )
                .await
            }
            _ => Err(format!("Unknown tool: {tool_name}")),
        }
    }

    async fn get_service_context(&self, _options: Option<&Value>) -> ServiceContext {
        // Media server has no persistent state to expose in system prompt.
        ServiceContext::new(String::new())
    }
}
