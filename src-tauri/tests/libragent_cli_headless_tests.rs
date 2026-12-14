//! Integration tests for `libragent-cli` headless execution (#2703).
//!
//! Validates all acceptance criteria from #2703 and `docs/specs/libragent-cli-interface.md`:
//! - Headless invocation is `-p / --prompt`, or a prompt piped on `stdin`
//! - No TTY and no prompt is a usage error (`2`); there is no auto-headless
//! - There is no `--hook`
//! - Final result on `stdout` (`text`, `json`, and `stream-json` full trace)
//! - Default mode (`normal`) does not skip approvals; approval stop exits `3`,
//!   user question/secret stop exits `4`, timeout exits `124`, interrupt exits `130`/`143`
//! - Session is ephemeral: inherits profile settings/assistants without touching
//!   or appearing in the shared GUI/TUI session list
//! - Multiple headless runs proceed concurrently without blocking one another

// Split into focused parts (#3439); this file stays the test-binary entrypoint.
#[path = "libragent_cli_headless_tests/harness.rs"]
mod harness;
#[path = "libragent_cli_headless_tests/headless_runs.rs"]
mod headless_runs;
#[path = "libragent_cli_headless_tests/inspect_session.rs"]
mod inspect_session;
#[path = "libragent_cli_headless_tests/list_sessions.rs"]
mod list_sessions;
#[path = "libragent_cli_headless_tests/scheduler_and_write_back.rs"]
mod scheduler_and_write_back;
#[path = "libragent_cli_headless_tests/snapshot_and_continuation.rs"]
mod snapshot_and_continuation;
#[path = "libragent_cli_headless_tests/write_back_secrets.rs"]
mod write_back_secrets;
