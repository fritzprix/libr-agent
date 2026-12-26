//! Startup path-override warnings for the frontend toast (#3788).
//!
//! Warn-only: the command never blocks or fails the app start; it lets the UI
//! surface unsafe `LIBRAGENT_DATA_DIR` / `LIBRAGENT_DB_PATH` locations (shared
//! folders, other OS users on a shared machine) once at mount.

use crate::profile::OverrideWarning;

#[tauri::command]
pub fn get_startup_path_warnings() -> Vec<OverrideWarning> {
    crate::profile::startup_override_warnings()
}
