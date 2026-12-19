//! Pure planning, validation, and window-scoping decisions for the debug E2E
//! UI control plane (#2902).
//!
//! This file is the facade. Each responsibility owns one submodule, and each
//! submodule carries its own tests:
//!
//! - [`geometry`] - viewport coordinate mapping, window read-back validation,
//!   and the focus and z-order occlusion checks that gate OS input.
//! - [`navigate`] - `ui/navigate` path, panel, and session-ref validation.
//! - [`input`] - `ui/input` target resolution, action validation, and
//!   `desktop` argument building.
//! - [`drag_drop`] - `ui/drag-drop` validation and Tauri drag event rendering.
//! - [`wait`] - harness wait-condition parsing.
//!
//! Kept free of Tauri/runtime state so every decision is directly unit-testable.
//!
//! The re-exports keep every importer path stable: `e2e_control::ui` globs this
//! module, `e2e_control::ui_snapshot` names `ui_plan` fully qualified, and
//! `e2e_control::mod` re-exports the names from it.

mod drag_drop;
mod geometry;
mod input;
mod navigate;
mod wait;

pub use crate::mcp::builtin::desktop::handlers::clamp_to_window_bounds as clamp_to_viewport;
pub use drag_drop::*;
pub use geometry::*;
pub use input::*;
pub use navigate::*;
pub use wait::*;
