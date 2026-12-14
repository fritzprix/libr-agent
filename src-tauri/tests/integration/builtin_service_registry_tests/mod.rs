//! Integration tests for the builtin service registry and tool-call utilities
//! in `agent::tools`.
//!
//! These tests live in `tests/` (not `#[cfg(test)]` inside the lib) because
//! `[lib] test = false` is required for the cdylib/staticlib Tauri build.
//! Running: `cargo test --tests`
//
// The 1236-line monolith was split into focused parts (#3446); the module path
// builtin_service_registry_tests stays stable for integration/mod.rs.

mod aliases_and_surface;
mod desktop_control;
mod harness;
mod media_capture;
mod service_registry;
mod tool_results;
mod tool_schemas;
