//! The tool surface and per-session external tool caches for
//! [`MCPServiceProxy`]: deterministic listing (#3315) and the eager-discovery
//! cache get/set used during session creation.

use crate::mcp::types::MCPTool;
use std::collections::HashMap;

impl super::MCPServiceProxy {
    /// Get list of available builtin tool IDs in sorted order.
    ///
    /// `builtin_servers` is a `HashMap`, so key order varies per instance.
    /// Sorting keeps the `tools` array byte-identical across sessions and
    /// restarts, which keeps provider prompt caches
    /// (`OpenAi::prompt_cache_key`) valid (issue #3315).
    pub fn builtin_tool_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.builtin_servers.keys().cloned().collect();
        ids.sort();
        ids
    }

    /// Get the number of builtin servers
    pub fn builtin_server_count(&self) -> usize {
        self.builtin_servers.len()
    }

    /// Get tools from a specific builtin server, sorted by their prefixed name.
    ///
    /// Sorting at this boundary makes the order independent of how each server
    /// builds its tool list, so `collect_available_tools` output stays
    /// byte-identical across sessions and restarts (issue #3315). Within one
    /// server the `{server_id}__` prefix is constant and tool names are
    /// unique, so this is a total order.
    pub fn get_builtin_server_tools(&self, server_id: &str) -> Vec<crate::mcp::types::MCPTool> {
        self.builtin_servers
            .get(server_id)
            .map(|server| {
                let mut tools: Vec<crate::mcp::types::MCPTool> = server
                    .tools()
                    .into_iter()
                    .map(|mut tool| {
                        // Normalize tool name to include builtin prefix and server ID
                        // This ensures the orchestrator can correctly route the tool call back to this proxy
                        // format: builtin_{server_id}__{tool_name}
                        tool.name = format!("{}__{}", server_id, tool.name);
                        tool
                    })
                    .collect();
                tools.sort_by(|left, right| left.name.cmp(&right.name));
                tools
            })
            .unwrap_or_default()
    }

    /// Flatten a per-server tool cache into a deterministic order: servers in
    /// sorted `server_name` order, tools within each server sorted by name.
    ///
    /// The caches are `HashMap`s whose iteration order varies per instance.
    /// Sorting keeps `collect_available_tools` byte-identical across sessions
    /// and restarts so provider prompt caches stay valid (issue #3315).
    fn sorted_cached_tools(cache: &HashMap<String, Vec<MCPTool>>) -> Vec<MCPTool> {
        let mut entries: Vec<(&String, &Vec<MCPTool>)> = cache.iter().collect();
        entries.sort_unstable_by_key(|(server_name, _)| *server_name);
        let mut tools = Vec::new();
        for (_, server_tools) in entries {
            let mut sorted = server_tools.clone();
            sorted.sort_by(|left, right| left.name.cmp(&right.name));
            tools.extend(sorted);
        }
        tools
    }

    /// Get cached tools from session-isolated stdio servers
    ///
    /// Returns tools that were fetched during session creation (eager tool discovery).
    /// These tools are from stdio servers that are spawned per-session for isolation.
    ///
    /// # Returns
    /// * `Vec<MCPTool>` - All cached tools from all session stdio servers, in deterministic order
    pub async fn get_session_stdio_tools(&self) -> Vec<MCPTool> {
        let cache = self.session_stdio_tool_cache.read().await;
        Self::sorted_cached_tools(&cache)
    }

    /// Set cached tools for a specific session-isolated stdio server
    ///
    /// This is called during session creation to store tools fetched from
    /// eagerly-spawned stdio servers.
    ///
    /// # Arguments
    /// * `server_name` - Name of the stdio server
    /// * `tools` - List of tools from that server
    pub async fn set_session_stdio_tools(&self, server_name: String, tools: Vec<MCPTool>) {
        let mut cache = self.session_stdio_tool_cache.write().await;
        cache.insert(server_name, tools);
    }

    /// Get cached tools from session-isolated HTTP servers, in deterministic order
    pub async fn get_session_http_tools(&self) -> Vec<MCPTool> {
        let cache = self.session_http_tool_cache.read().await;
        Self::sorted_cached_tools(&cache)
    }

    /// Set cached tools for a specific session-isolated HTTP server
    pub async fn set_session_http_tools(&self, server_name: String, tools: Vec<MCPTool>) {
        let mut cache = self.session_http_tool_cache.write().await;
        cache.insert(server_name, tools);
    }

    /// Check if HTTP tools are cached for a specific server in this session
    ///
    /// # Arguments
    /// * `server_name` - Name of the HTTP server to check
    ///
    /// # Returns
    /// * `bool` - true if tools are cached, false otherwise
    pub async fn has_http_tools_cached(&self, server_name: &str) -> bool {
        let cache = self.session_http_tool_cache.read().await;
        cache.contains_key(server_name)
    }
}
