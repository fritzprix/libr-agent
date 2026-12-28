//! Coarse GUI startup phases (#3853).
//!
//! The window-first GUI startup runs the database bootstrap after the Tauri
//! window exists, so the frontend can show a localized progress view instead
//! of a blank window during heavy SQLCipher migration work. The backend
//! publishes phase transitions here and — when a GUI emitter is registered —
//! as `startup-phase` events. The `get_startup_status` pull command lets the
//! frontend read the current state at mount: events alone can be lost before
//! the webview has registered its listeners.
//!
//! This module stays free of the `gui` feature so headless builds (which run
//! the same `database.rs` code) can call [`set_phase`] without an emitter.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

/// Coarse startup phase shown by the frontend gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupPhase {
    /// Database bootstrap has not started yet (window up, task queued).
    Pending,
    /// Legacy plaintext DB → verified encrypted copy migration (#3789).
    EncryptingDb,
    /// Pre-migration `VACUUM INTO` backup (#2618).
    BackingUp,
    /// SeaORM schema migrations.
    Migrating,
    /// Database and repositories are initialized; the app can mount.
    Ready,
    /// Fatal database startup error; the gate shows the error view.
    Error,
}

impl StartupPhase {
    /// Stable wire name (matches the serde representation).
    pub fn as_str(self) -> &'static str {
        match self {
            StartupPhase::Pending => "pending",
            StartupPhase::EncryptingDb => "encrypting_db",
            StartupPhase::BackingUp => "backing_up",
            StartupPhase::Migrating => "migrating",
            StartupPhase::Ready => "ready",
            StartupPhase::Error => "error",
        }
    }

    /// Terminal phases: once reached, late events must not reopen the gate.
    pub fn is_terminal(self) -> bool {
        matches!(self, StartupPhase::Ready | StartupPhase::Error)
    }
}

/// Fatal error details rendered by the gate's error view.
#[derive(Clone, Debug, serde::Serialize)]
pub struct StartupError {
    pub title: String,
    pub guidance: String,
    pub detail: String,
}

/// Snapshot returned by `get_startup_status` and emitted as `startup-phase`.
#[derive(Clone, Debug, serde::Serialize)]
pub struct StartupStatus {
    pub phase: StartupPhase,
    pub error: Option<StartupError>,
}

impl Default for StartupStatus {
    fn default() -> Self {
        Self {
            phase: StartupPhase::Pending,
            error: None,
        }
    }
}

type Emitter = Box<dyn Fn(StartupStatus) + Send + Sync + 'static>;

static STATUS: OnceLock<Mutex<StartupStatus>> = OnceLock::new();
static EMITTER: OnceLock<Mutex<Option<Emitter>>> = OnceLock::new();
static PRE_WINDOW_INIT_DONE: OnceLock<AtomicBool> = OnceLock::new();

fn status_slot() -> &'static Mutex<StartupStatus> {
    STATUS.get_or_init(|| Mutex::new(StartupStatus::default()))
}

fn emitter_slot() -> &'static Mutex<Option<Emitter>> {
    EMITTER.get_or_init(|| Mutex::new(None))
}

fn pre_window_slot() -> &'static AtomicBool {
    PRE_WINDOW_INIT_DONE.get_or_init(|| AtomicBool::new(false))
}

/// A poisoned lock still holds a consistent `StartupStatus`; recover it
/// instead of panicking mid-startup.
fn lock_recover<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Register the event emitter used for phase transitions (the GUI setup hook,
/// before the database bootstrap starts). A second registration replaces the
/// first; single-app processes never hit that path.
pub fn register_emitter(emitter: impl Fn(StartupStatus) + Send + Sync + 'static) {
    *lock_recover(emitter_slot()) = Some(Box::new(emitter));
}

fn publish(phase: StartupPhase, error: Option<StartupError>) {
    let status = {
        let mut slot = lock_recover(status_slot());
        slot.phase = phase;
        slot.error = error;
        slot.clone()
    };
    log::info!("🚦 Startup phase: {}", phase.as_str());
    if let Some(emitter) = lock_recover(emitter_slot()).as_ref() {
        emitter(status);
    }
}

/// Record a coarse startup phase and notify the registered emitter.
pub fn set_phase(phase: StartupPhase) {
    publish(phase, None);
}

/// Emit `phase` only while startup is still in progress. Post-startup callers
/// (connection reopens, tests) must not push the status backwards — a
/// remounted frontend would otherwise show a stale gate with no further event
/// to release it.
pub fn set_phase_during_startup(phase: StartupPhase) {
    let current = lock_recover(status_slot()).phase;
    if !current.is_terminal() {
        publish(phase, None);
    }
}

/// Record a fatal startup error; the frontend gate shows the error view.
pub fn set_error(title: impl Into<String>, guidance: impl Into<String>, detail: impl Into<String>) {
    publish(
        StartupPhase::Error,
        Some(StartupError {
            title: title.into(),
            guidance: guidance.into(),
            detail: detail.into(),
        }),
    );
}

/// Current startup status snapshot (pull command + test seam).
pub fn get_status() -> StartupStatus {
    lock_recover(status_slot()).clone()
}

/// Mark that the synchronous pre-window bootstrap already ran (hidden-WebView
/// TUI path, #2761), so `setup_app` does not run it a second time.
pub fn mark_pre_window_init_done() {
    pre_window_slot().store(true, Ordering::SeqCst);
}

/// Whether the pre-window bootstrap already ran.
pub fn pre_window_init_done() -> bool {
    pre_window_slot().load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    // The status and emitter slots are process-global and Rust runs tests in
    // parallel threads; serialize them like the frontend_ready tests do.
    static TEST_LOCK: StdMutex<()> = StdMutex::new(());

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn set_phase_updates_the_pulled_status() {
        let _guard = lock();
        set_phase(StartupPhase::Migrating);
        let status = get_status();
        assert_eq!(status.phase, StartupPhase::Migrating);
        assert!(status.error.is_none());
    }

    #[test]
    fn set_error_stores_the_rendered_details() {
        let _guard = lock();
        set_error("Title", "Guidance", "Detail");
        let status = get_status();
        assert_eq!(status.phase, StartupPhase::Error);
        let error = status.error.expect("error details");
        assert_eq!(error.title, "Title");
        assert_eq!(error.guidance, "Guidance");
        assert_eq!(error.detail, "Detail");
    }

    #[test]
    fn phase_serializes_as_snake_case() {
        let _guard = lock();
        let json = serde_json::to_string(&StartupPhase::EncryptingDb).expect("serialize");
        assert_eq!(json, "\"encrypting_db\"");
        let json = serde_json::to_string(&StartupPhase::BackingUp).expect("serialize");
        assert_eq!(json, "\"backing_up\"");
        assert_eq!(StartupPhase::Ready.as_str(), "ready");
        assert!(StartupPhase::Ready.is_terminal());
        assert!(StartupPhase::Error.is_terminal());
        assert!(!StartupPhase::Migrating.is_terminal());
    }

    #[test]
    fn status_snapshot_serializes_for_the_frontend() {
        let _guard = lock();
        set_error("T", "G", "D");
        let json = serde_json::to_value(get_status()).expect("serialize status");
        assert_eq!(json["phase"], "error");
        assert_eq!(json["error"]["title"], "T");
        assert_eq!(json["error"]["guidance"], "G");
        assert_eq!(json["error"]["detail"], "D");
    }

    #[test]
    fn registered_emitter_receives_published_statuses() {
        let _guard = lock();
        let seen = std::sync::Arc::new(StdMutex::new(Vec::new()));
        let collector = std::sync::Arc::clone(&seen);
        register_emitter(move |status| {
            collector
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(status.phase);
        });
        set_phase(StartupPhase::EncryptingDb);
        set_phase(StartupPhase::BackingUp);
        let phases = seen.lock().expect("collector");
        // Other tests may interleave publishes; assert our two landed in order
        // as a subsequence.
        let first = phases
            .iter()
            .position(|phase| *phase == StartupPhase::EncryptingDb)
            .expect("encrypting_db published");
        let rest = &phases[first + 1..];
        assert!(
            rest.iter().any(|phase| *phase == StartupPhase::BackingUp),
            "backing_up published after encrypting_db"
        );
    }

    #[test]
    fn pre_window_flag_round_trips() {
        // One-way global state: a sibling test may have set it already, so
        // only assert monotonic behavior (never goes back to false).
        let before = pre_window_init_done();
        mark_pre_window_init_done();
        assert!(pre_window_init_done());
        assert!(before || pre_window_init_done());
    }
}
