//! Tool-approval tests (#3683), split from the former single-file `tests.rs`
//! into purposeful groups. The `#[cfg(test)]` gate lives on the `mod tests`
//! declaration in `tool_approvals/mod.rs` and covers this whole tree.

mod approval_modes;
mod as_root;
mod code_enforced;
mod config_scheduled;
mod mcp_server;
mod tool_names;
