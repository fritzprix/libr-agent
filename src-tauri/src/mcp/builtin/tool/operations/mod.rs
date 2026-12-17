//! MCP tool server mutation and discovery handlers.
//!
//! Public API is re-exported here so `tool/mod.rs` can keep calling `operations::*`.

mod catalog;
mod list;
mod mutations;
mod persistence;
mod select_tools;
mod verify;

pub(crate) use catalog::matching_catalog_preset;
pub use list::list_tools;
pub(crate) use mutations::secrets_reused_by;
pub use mutations::{delete_server, register_server, update_server};
pub use select_tools::select_tools;
pub(crate) use select_tools::{
    apply_or_reset_session_tool_override, approval_preview as select_tools_approval_preview,
    TOOL_NAME,
};
pub use verify::verify_server;
