//! Session lifecycle management: resume, config update, and status transitions.
//!
//! `resume` loads a persisted session back into the active map, `config_update` applies
//! configuration changes to a live session, and `status` owns every status transition
//! (plain, with-reason, with-dispatcher) plus the queued-to-busy promotion.

mod config_update;
mod resume;
mod status;

pub use config_update::update_session_config;
pub use resume::resume_session;
pub use status::{
    promote_queued_session_to_busy, promote_queued_session_to_busy_with_dispatcher,
    record_session_error_with_dispatcher, stale_busy_repair_allowed, update_session_status,
    update_session_status_with_dispatcher, update_session_status_with_reason,
    update_session_status_with_reason_and_dispatcher,
};
