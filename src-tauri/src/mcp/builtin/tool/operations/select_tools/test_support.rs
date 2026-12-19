//! Shared fixtures for the `select_tools` tests.

use serde_json::Value;

use crate::mcp::types::MCPResult;

use super::selection::{validate_selection, KnownServer, Selection};

pub(super) fn servers() -> Vec<KnownServer> {
    vec![
        KnownServer {
            id: "srv-1".to_string(),
            name: "GitHub".to_string(),
            tool_count: None,
        },
        KnownServer {
            id: "srv-2".to_string(),
            name: "Slack".to_string(),
            tool_count: None,
        },
    ]
}

pub(super) fn selection(args: Value) -> Result<Selection, MCPResult> {
    validate_selection(&args, &servers())
}
