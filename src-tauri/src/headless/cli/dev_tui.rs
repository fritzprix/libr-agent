//! The hidden developer flag that keeps the terminal TUI reachable (#2861).
//!
//! Lives in `headless/cli` so the non-GUI CLI parser can read the flag
//! without the `tui` module, which needs the `gui` feature (#3348): the TUI
//! itself stays behind `gui` and `libragent-cli` builds without it.

/// Environment variable that opens the TUI (#2861).
///
/// The terminal TUI is a developer-only mode: no user-facing help advertises
/// it and the libragent-cli CLI no longer selects it from an interactive TTY. Setting
/// this variable to `1` keeps the whole TUI reachable for debugging.
pub const DEV_TUI_ENV: &str = "LIBRAGENT_ENABLE_TUI";

/// True when the hidden developer flag opens the TUI (#2861).
pub fn dev_tui_enabled() -> bool {
    std::env::var(DEV_TUI_ENV).ok().as_deref() == Some("1")
}
