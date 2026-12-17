//! Headless execution and CLI entry point for `libragent-cli` (#2703).
//!
//! Architecture:
//! - `cli`: Flag parsing, TTY/stdin mode selection, and exit code constants (`0`, `1`, `2`, `3`, `4`, `124`, `130`, `143`).
//! - `output`: `text`, `json`, and `stream-json` formatters on `stdout`.
//! - `ephemeral_db`: Per-process `TempDir` and read-only SQLite snapshot of the user's profile DB with session tables cleared.
//! - `runner`: Ephemeral session execution monitor (completion, approval stop `3`, question/secret stop `4`, timeout `124`, interrupt `130`/`143`, error `1`).
//! - `launch`: headless dispatch detection (`--headless` / `--session`), console attach, piped stdin (#2887).
//! - `runtime`: ephemeral database, fork base, write-back, and cleanup lifecycle (#2887).
//! - `inspect`: `--list-sessions` / `--inspect-session` queries and previews (#2887).
//! - `turn`: one headless turn on a plain Tokio runtime — no Tauri app, no
//!   WebView (#3347).

pub mod cli;
pub mod ephemeral_db;
pub mod output;
pub mod runner;
pub mod writeback;

mod inspect;
mod launch;
mod runtime;
mod turn;

use self::launch::should_read_piped_stdin;
use self::turn::run_headless_turn;
use crate::headless::cli::{
    exit_codes, parse_cli, CliCommand, CliUsageError, HeadlessArgs, TtyState,
};
use std::io::{IsTerminal, Read, Write};

// The integration tests (`tests/libragent_cli_headless_tests.rs`) drive these directly, so
// they stay on the `crate::headless` root even though they now live in submodules.
pub use inspect::{run_inspect_session, run_list_sessions};
#[cfg(test)]
pub use launch::set_headless_marker_for_test;
pub use launch::{attach_parent_console, is_headless_run, mark_headless, wants_headless};
pub use runtime::{init_ephemeral_database, EphemeralHeadlessRuntime, SessionForkBase};

/// Entry point for the `libragent-cli` binary.
pub fn run_libragent_cli_main() -> i32 {
    // Every `libragent-cli` invocation is headless, but its argv carries no
    // headless flag, so argv scanning alone would report a GUI run (#3519 G1.1).
    crate::headless::mark_headless();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let tty = TtyState {
        stdin_is_tty: std::io::stdin().is_terminal(),
        stdout_is_tty: std::io::stdout().is_terminal(),
    };

    let piped_stdin = if should_read_piped_stdin(&args, tty) {
        let mut buf = String::new();
        let _ = std::io::stdin().read_to_string(&mut buf);
        Some(buf)
    } else {
        None
    };

    match parse_cli(&args, tty, piped_stdin.as_deref()) {
        Ok(CliCommand::Help(text)) => {
            print!("{text}");
            let _ = std::io::stdout().flush();
            exit_codes::SUCCESS
        }
        Ok(CliCommand::Version(text)) => {
            println!("{text}");
            let _ = std::io::stdout().flush();
            exit_codes::SUCCESS
        }
        Ok(CliCommand::ListSessions(list_args)) => {
            let profile = crate::profile::resolve_profile();
            let source_db_path = crate::profile::db_path(profile);
            let mut stdout = std::io::stdout();
            let mut stderr = std::io::stderr();
            run_list_sessions(&list_args, &source_db_path, &mut stdout, &mut stderr)
        }
        Ok(CliCommand::InspectSession(inspect_args)) => {
            let profile = crate::profile::resolve_profile();
            let source_db_path = crate::profile::db_path(profile);
            let mut stdout = std::io::stdout();
            let mut stderr = std::io::stderr();
            run_inspect_session(&inspect_args, &source_db_path, &mut stdout, &mut stderr)
        }
        Ok(CliCommand::Headless(mut headless_args)) => {
            if let Err(usage_err) =
                apply_llm_limit_env_fallback(&mut headless_args, |key| std::env::var(key).ok())
            {
                eprintln!("{usage_err}");
                usage_err.exit_code()
            } else {
                run_headless_turn(headless_args)
            }
        }
        Ok(CliCommand::Tui(_tui_args)) => run_libragent_cli_tui_entry(),
        Err(usage_err) => {
            eprintln!("{usage_err}");
            usage_err.exit_code()
        }
    }
}

/// Entry for `libragent-cli` interactive TUI mode (#2701, #2854).
///
/// Headless (`-p`/`--prompt`) never calls this function. Shared-backend attach
/// is removed; use `--prompt` for non-interactive execution.
fn run_libragent_cli_tui_entry() -> i32 {
    eprintln!(
        "error: interactive TUI / shared-backend attach is not available; pass -p / --prompt <text> for headless execution."
    );
    exit_codes::ERROR
}

/// Environment variables that seed the per-run LLM limits when the matching
/// `libragent-cli` flag is absent (#3342). The flag always wins over the variable.
const CONTEXT_WINDOW_ENV: &str = "LIBRAGENT_LLM_CONTEXT_WINDOW";
const MAX_OUTPUT_TOKENS_ENV: &str = "LIBRAGENT_LLM_MAX_OUTPUT_TOKENS";

/// Fill `context_window` / `max_output_tokens` from the environment when the
/// flags did not set them. An unset or blank variable leaves the flag as
/// `None`; a set-but-invalid value (non-integer or zero) is a usage error,
/// the same as an invalid flag value.
fn apply_llm_limit_env_fallback(
    args: &mut HeadlessArgs,
    get_env: impl Fn(&str) -> Option<String>,
) -> Result<(), CliUsageError> {
    if args.context_window.is_none() {
        if let Some(raw) = non_empty_trimmed(get_env(CONTEXT_WINDOW_ENV)) {
            args.context_window = Some(parse_env_positive(CONTEXT_WINDOW_ENV, &raw)?);
        }
    }
    if args.max_output_tokens.is_none() {
        if let Some(raw) = non_empty_trimmed(get_env(MAX_OUTPUT_TOKENS_ENV)) {
            args.max_output_tokens = Some(parse_env_positive(MAX_OUTPUT_TOKENS_ENV, &raw)?);
        }
    }
    Ok(())
}

fn non_empty_trimmed(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn parse_env_positive<T>(var: &str, raw: &str) -> Result<T, CliUsageError>
where
    T: std::str::FromStr<Err = std::num::ParseIntError> + Ord + Default,
{
    raw.parse::<T>()
        .ok()
        .filter(|value| *value > T::default())
        .ok_or_else(|| {
            CliUsageError::new(format!(
                "invalid {var} value '{raw}' (expected a positive integer number of tokens)"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::launch::args_want_headless;
    use super::{apply_llm_limit_env_fallback, parse_cli};
    use crate::headless::cli::{exit_codes, CliCommand, HeadlessArgs, TtyState};

    fn argv(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn headless_and_session_flags_select_headless_dispatch() {
        assert!(args_want_headless(argv(&["--headless", "-p", "hi"])));
        assert!(args_want_headless(argv(&["-p", "hi", "--headless"])));
        assert!(args_want_headless(argv(&["--session", "s-1", "-p", "hi"])));
        assert!(args_want_headless(argv(&["--session=s-1"])));
    }

    #[test]
    fn option_values_never_select_headless_dispatch() {
        // A value token that reads like a flag is still just a value.
        assert!(!args_want_headless(argv(&["-p", "--session"])));
        assert!(!args_want_headless(argv(&["--assistant", "--headless"])));
        // After `--`, everything is a positional prompt.
        assert!(!args_want_headless(argv(&["--", "--headless"])));
        assert!(!args_want_headless(argv(&[])));
        assert!(!args_want_headless(argv(&["--headlined"])));
    }

    #[test]
    fn read_only_view_flags_select_headless_dispatch() {
        // #2885: `libragent --inspect-session` and `libragent --list-sessions`
        // must run in-process like `libragent-cli` — never boot a second GUI.
        assert!(args_want_headless(argv(&["--inspect-session", "s-1"])));
        assert!(args_want_headless(argv(&[
            "--turn",
            "2",
            "--inspect-session",
            "s-1"
        ])));
        assert!(args_want_headless(argv(&["--list-sessions"])));
        // Values that merely read like these flags are still just values.
        assert!(!args_want_headless(argv(&["-p", "--list-sessions"])));
        assert!(!args_want_headless(argv(&["--", "--inspect-session"])));
    }

    /// Issue #2885: headless stdout carries only the `--output-format`
    /// document. The logger used to mirror every line to stdout, so
    /// `--output-format json` printed 40+ `[time][target][LEVEL]` lines
    /// before the result line and the stream failed to parse.
    ///
    /// stdout purity can only be observed from outside, so this test
    /// re-executes the test binary in "helper" mode — headless logger, a
    /// few log lines (including a `[webview]` frontend log), and one JSON
    /// final output — then asserts the helper child's captured stdout is a
    /// single JSON value and its stderr holds the log lines.
    #[test]
    fn json_output_stdout_stays_a_single_json_value() {
        use crate::execution_mode::ExecutionMode;
        use crate::headless::cli::OutputFormat;
        use crate::headless::output::{write_final_output, HeadlessResultPayload};

        const HELPER_ENV: &str = "LIBRAGENT_JSON_STDOUT_HELPER";
        if std::env::var_os(HELPER_ENV).is_some() {
            // Helper mode: mimic a headless run's output path — logger to
            // stderr + file, formatter result to stdout.
            let log_dir = tempfile::tempdir().expect("log dir");
            crate::logger::setup_headless_file_logger(log_dir.path().to_path_buf(), 1)
                .expect("headless logger");
            log::info!("startup log line");
            log::info!(target: "[webview]", "frontend ready log line");
            let payload = HeadlessResultPayload::completed(
                "42".to_string(),
                "/tmp/ws".to_string(),
                ExecutionMode::Normal,
            );
            let mut stdout = std::io::stdout();
            let mut stderr = std::io::stderr();
            write_final_output(OutputFormat::Json, &payload, &mut stdout, &mut stderr)
                .expect("write json output"); // flushes stdout
                                              // Exit right after the result so the harness prints no trailing
                                              // `ok`/summary after the JSON document.
            std::process::exit(0);
        }

        let exe = std::env::current_exe().expect("test binary path");
        let output = std::process::Command::new(exe)
            .args([
                "--exact",
                "headless::tests::json_output_stdout_stays_a_single_json_value",
                "--test-threads=1",
            ])
            .env(HELPER_ENV, "1")
            .output()
            .expect("re-execute test binary as json stdout helper");
        assert!(
            output.status.success(),
            "helper run failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // The harness writes `running 1 test` and a `test <name> ... `
        // prefix (no newline) before the helper body runs; the helper then
        // exits right after the JSON, so the first `{` starts the result
        // document and nothing may follow it but whitespace. Log lines
        // mirroring to stdout would sit in the prefix or after the JSON
        // and fail one of the two assertions below.
        let stdout = String::from_utf8_lossy(&output.stdout);
        let prefix = stdout.split('{').next().expect("split at first brace");
        assert!(
            !prefix.contains("startup log line")
                && !prefix.contains("frontend ready log line")
                && !prefix.contains("[INFO]"),
            "log lines must never reach stdout: {stdout:?}"
        );
        let json_start = stdout
            .find('{')
            .unwrap_or_else(|| panic!("expected one JSON result on stdout; got: {stdout:?}"));
        let value: serde_json::Value = serde_json::from_str(stdout[json_start..].trim())
            .unwrap_or_else(|e| panic!("stdout must hold one JSON value ({e}); got: {stdout:?}"));
        assert_eq!(value["type"], "result");
        assert_eq!(value["status"], "completed");

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("startup log line") && stderr.contains("frontend ready log line"),
            "logs must go to stderr, not be lost: {stderr:?}"
        );
    }

    /// #3342: build `HeadlessArgs` through the real parser so the env
    /// fallback tests never hand-roll the struct.
    fn headless_args_for_env_test() -> HeadlessArgs {
        let tty = TtyState {
            stdin_is_tty: true,
            stdout_is_tty: true,
        };
        match parse_cli(&argv(&["-p", "hi"]), tty, None).expect("parse headless") {
            CliCommand::Headless(args) => args,
            other => panic!("expected Headless, got {other:?}"),
        }
    }

    #[test]
    fn llm_limit_env_fallback_flag_wins_and_env_fills() {
        let mut args = headless_args_for_env_test();
        args.context_window = Some(64_000);
        let env = [
            ("LIBRAGENT_LLM_CONTEXT_WINDOW", "128000"),
            ("LIBRAGENT_LLM_MAX_OUTPUT_TOKENS", "32000"),
        ];
        apply_llm_limit_env_fallback(&mut args, |key| {
            env.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.to_string())
        })
        .expect("valid env values");
        assert_eq!(args.context_window, Some(64_000), "the flag wins");
        assert_eq!(args.max_output_tokens, Some(32_000), "env fills the gap");
    }

    #[test]
    fn llm_limit_env_invalid_values_are_usage_errors() {
        for (key, bad) in [
            ("LIBRAGENT_LLM_CONTEXT_WINDOW", "abc"),
            ("LIBRAGENT_LLM_CONTEXT_WINDOW", "0"),
            ("LIBRAGENT_LLM_CONTEXT_WINDOW", "-5"),
            ("LIBRAGENT_LLM_MAX_OUTPUT_TOKENS", "1.5"),
            ("LIBRAGENT_LLM_MAX_OUTPUT_TOKENS", "0"),
        ] {
            let mut args = headless_args_for_env_test();
            let err =
                apply_llm_limit_env_fallback(&mut args, |k| (k == key).then(|| bad.to_string()))
                    .expect_err("invalid env value must fail");
            assert_eq!(err.exit_code(), exit_codes::USAGE_ERROR);
            assert!(err.message.contains(key), "{}", err.message);
        }
    }

    #[test]
    fn llm_limit_env_unset_or_blank_leaves_flags_untouched() {
        let mut args = headless_args_for_env_test();
        apply_llm_limit_env_fallback(&mut args, |_| None).expect("no env");
        apply_llm_limit_env_fallback(&mut args, |_| Some("   ".to_string()))
            .expect("blank env is unset");
        assert_eq!(args.context_window, None);
        assert_eq!(args.max_output_tokens, None);
    }
}
