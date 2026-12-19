//! Pure planning, validation, and window-scoping decisions for the debug E2E
//! UI control plane (#2902).
//!
//! Purposeful modules (split per #3666):
//! - [`geometry`] — viewport coordinate mapping and window z-order safety
//! - [`navigate`] — `ui/navigate` path/panel validation
//! - [`input`] — `ui/input` normalization and desktop argument building
//! - [`drag_drop`] — `ui/drag-drop` planning and Tauri event mapping (#3605)
//! - [`wait`] — wait-condition parsing
//!
//! Kept free of Tauri/runtime state so every decision — focus + z-order
//! occlusion checks, viewport coordinate mapping, route/panel validation,
//! input normalization, and wait-condition parsing — is directly
//! unit-testable. The facade re-exports the full surface, so importers
//! (`ui.rs`, `ui_snapshot.rs`, `mod.rs`) keep their imports unchanged.

mod drag_drop;
mod geometry;
mod input;
mod navigate;
mod wait;

pub use drag_drop::*;
pub use geometry::*;
pub use input::*;
pub use navigate::*;
pub use wait::*;
