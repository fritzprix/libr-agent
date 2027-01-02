//! Current GUI startup phase for the frontend startup gate (#3853).
//!
//! Pull-based companion to the `startup-phase` events: events emitted while
//! the webview is still loading can be missed, so the gate reads this command
//! at mount and then listens for live transitions.

use crate::lifecycle::startup_status::{get_status, StartupStatus};

#[tauri::command]
pub fn get_startup_status() -> StartupStatus {
    get_status()
}
