//! Cross-platform process liveness, process-tree discovery, and termination helpers.

mod kill;
mod liveness;
#[cfg(unix)]
mod tree;

#[cfg(all(test, unix))]
mod tests;

#[cfg(test)]
pub(crate) use kill::force_kill_process;
pub(crate) use kill::force_kill_process_tree;
#[cfg(unix)]
pub use kill::{watch_process_tree_on_app_exit, ProcessTreeAppExitWatch};
pub(crate) use liveness::{pid_is_proven_dead, process_is_alive, process_start_marker};

/// Preserve useful context when a blocking process-management task fails.
pub(crate) fn describe_join_error(error: tokio::task::JoinError) -> String {
    if error.is_panic() {
        let payload = error.into_panic();
        if let Some(message) = payload.downcast_ref::<String>() {
            return format!("blocking process task panicked: {message}");
        }
        if let Some(message) = payload.downcast_ref::<&'static str>() {
            return format!("blocking process task panicked: {message}");
        }
        return "blocking process task panicked with a non-text payload".to_string();
    }

    if error.is_cancelled() {
        return "blocking process task was cancelled".to_string();
    }

    format!("blocking process task failed: {error}")
}
