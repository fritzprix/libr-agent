//! Filename/content search behavior tests.
//!
//! Test bodies moved verbatim from the former monolith (#3441); the
//! 827-line `search_core.rs` was split into focused parts (#3687). The
//! module path `search_core` stays stable for
//! `workspace_search_tests/mod.rs`. Boundaries:
//! - `skips` — heavyweight directories, `.libragent` internal artifacts,
//!   and snake_case skip-count keys.
//! - `rejects` — direct internal-artifact targets and invalid inputs
//!   (empty query/pattern, oversized file).
//! - `multiline_regex` — multiline patterns and line anchors (incl. CRLF).
//! - `pagination` — match-based limit/offset pagination across files.
//! - `gitignore` — top-level, nested, and `*`-only gitignore rules.
//!
//! The facade re-exports the directory's shared harness
//! (`pub use super::harness;`), so every part keeps the sibling-identical
//! `use super::harness::*;` import and no importer path changes.

pub use super::harness;

mod gitignore;
mod multiline_regex;
mod pagination;
mod rejects;
mod skips;
