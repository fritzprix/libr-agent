//! Shell tool entry handlers for `WorkspaceServer`.
//!
//! Split by concern (issue #3671):
//!
//! - [`parsing`] — input parsing and pre-execution syntax/timeout validation
//! - [`policy_gate`] — the shell policy block gate with unsafe-mode bypass
//! - [`run_shell`] — the isolated `runShell`/`runPowerShell` entry handler
//! - [`execute`] — the persistent and async entry handlers
//!
//! Inherent methods need no re-export: they live with `WorkspaceServer`
//! regardless of module, and no importer paths into `handlers::*` exist.

mod execute;
mod parsing;
mod policy_gate;
mod run_shell;
