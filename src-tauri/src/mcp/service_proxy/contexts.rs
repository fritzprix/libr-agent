//! Service-context collection for [`MCPServiceProxy`]: queries every builtin
//! server in parallel and appends the external-channel prompt section.

use crate::mcp::types::{ContextVolatility, ServiceContext};
use std::collections::HashMap;

impl super::MCPServiceProxy {
    /// Collect service contexts from all builtin servers
    ///
    /// Queries all registered builtin servers in parallel. Servers that report
    /// no active state via `has_active_state()` are skipped to avoid
    /// unnecessary DB round-trips when context would be empty.
    ///
    /// # Returns
    /// * `HashMap<String, ServiceContext>` - Map of tool_id -> ServiceContext
    pub async fn get_service_contexts(
        &self,
        assistant_id: Option<&str>,
    ) -> HashMap<String, ServiceContext> {
        let options = serde_json::to_value(crate::mcp::types::ServiceContextOptions {
            session_id: Some(self.session_id.clone()),
            assistant_id: assistant_id.map(str::to_string),
        })
        .ok();

        let futures: Vec<_> = self
            .builtin_servers
            .iter()
            .map(|(tool_id, server)| {
                let tool_id = tool_id.clone();
                let options = options.clone();
                async move {
                    if !server.has_active_state().await {
                        return None;
                    }
                    let context = server.get_service_context(options.as_ref()).await;
                    Some((tool_id, context))
                }
            })
            .collect();

        let mut contexts: HashMap<String, ServiceContext> = futures::future::join_all(futures)
            .await
            .into_iter()
            .flatten()
            .collect();

        if let Some(channel_context) = self.get_channel_service_context().await {
            contexts.insert("external_channels".to_string(), channel_context);
        }

        log::debug!(
            "Collected {} service contexts for session '{}' (parallel)",
            contexts.len(),
            self.session_id
        );

        contexts
    }

    async fn get_channel_service_context(&self) -> Option<ServiceContext> {
        let mut channels = self.session_managers.stdio.list_channel_metadata().await;
        channels.extend(self.session_managers.http.list_channel_metadata().await);

        if channels.is_empty() {
            return None;
        }

        channels.sort_by(|left, right| left.server_name.cmp(&right.server_name));

        let mut prompt = "\n\n## Channels\n".to_string();

        for channel in channels {
            prompt.push_str(&format!("\n### {}\n", channel.server_name));
            prompt.push_str("- This external MCP server can proactively inject channel messages into the session.\n");

            if channel.supports_permission_relay {
                prompt.push_str("- It also advertises remote permission relay support.\n");
            }

            if let Some(instructions) = channel.instructions.as_deref() {
                prompt.push_str("- Channel-specific instructions:\n");
                prompt.push_str(instructions.trim());
                prompt.push('\n');
            }
        }

        Some(ServiceContext::new(prompt).with_volatility(ContextVolatility::Stable))
    }
}
