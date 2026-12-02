//! Timezone-aware cron next-run computation and backward clock jump reconciliation.

use std::str::FromStr;

use chrono::TimeZone;
use cron::Schedule;

use crate::repositories::ScheduledTaskRepository;
use crate::scheduled::{normalize_cron, ScheduleTimezone};

/// Why `next_run_at` is later than the next cron occurrence, and where it
/// should go instead (#3125). `None` keeps the stored value.
///
/// `next_run_at` is an absolute epoch, so a backward wall-clock change (RTC
/// mismatch, manual time change, VM restore) leaves it in the future and the
/// task stays silent until wall time catches up. The fix is the missing
/// occurrence, not the cause: no RTC/NTP detection.
fn stale_future_next_run_target(
    cron_expression: &str,
    schedule_timezone: &str,
    stored_next_run_at: i64,
    now_ms: i64,
) -> Option<i64> {
    let next = compute_next_run_for_schedule_timezone(cron_expression, now_ms, schedule_timezone)
        .ok()
        .flatten()?;
    (stored_next_run_at > next).then_some(next)
}

/// Pull every enabled recurring task's `next_run_at` back to its next cron
/// occurrence when it sits in the future (#3125).
///
/// Called at the start of every tick, including startup, before the due list is
/// read. A due task is left alone: its `next_run_at` is never later than the
/// next occurrence, so missed slots are still not replayed. Failures are
/// warn-only — the tick must run the tasks it can.
pub(super) async fn reconcile_stale_future_next_runs(
    repo: &dyn ScheduledTaskRepository,
    now_ms: i64,
) {
    let tasks = match repo.list_enabled_recurring_tasks().await {
        Ok(tasks) => tasks,
        Err(e) => {
            log::warn!("⏰ Failed to load recurring scheduled tasks for the clock recheck: {e}");
            return;
        }
    };

    for task in tasks {
        let Some(cron_expression) = task.cron_expression.as_deref() else {
            continue;
        };
        let Some(stored_next_run_at) = task.next_run_at else {
            continue;
        };
        let Some(next_run_at) = stale_future_next_run_target(
            cron_expression,
            &task.schedule_timezone,
            stored_next_run_at,
            now_ms,
        ) else {
            continue;
        };

        match repo.snap_next_run_at_back(&task.id, next_run_at).await {
            Ok(true) => log::info!(
                "⏰ Scheduled task '{}' ({}) next run moved back to {} because the stored time was ahead of the clock",
                task.name,
                task.id,
                next_run_at
            ),
            Ok(false) => {}
            Err(e) => log::warn!(
                "⏰ Failed to move the next run back for scheduled task '{}' ({}): {}",
                task.name,
                task.id,
                e
            ),
        }
    }
}

/// Compute the next epoch-ms fire time from a cron expression using the given timezone.
/// Returns `None` if the expression is invalid or has no future occurrences.
pub fn compute_next_run_for_timezone<Tz: TimeZone>(
    cron_expression: &str,
    reference_ms: i64,
    timezone: Tz,
) -> Option<i64> {
    let normalized = normalize_cron(cron_expression);
    let schedule = Schedule::from_str(&normalized).ok()?;

    let after = timezone
        .timestamp_millis_opt(reference_ms + 1000)
        .single()?;

    schedule
        .after(&after)
        .next()
        .map(|dt| dt.timestamp_millis())
}

/// Compute the next fire time from a cron expression using the task's schedule timezone.
pub fn compute_next_run_for_schedule_timezone(
    cron_expression: &str,
    reference_ms: i64,
    schedule_timezone: &str,
) -> Result<Option<i64>, String> {
    let timezone = ScheduleTimezone::parse(schedule_timezone)?;
    let next_run = match timezone {
        ScheduleTimezone::Utc => {
            compute_next_run_for_timezone(cron_expression, reference_ms, chrono::Utc)
        }
        ScheduleTimezone::Local => {
            compute_next_run_for_timezone(cron_expression, reference_ms, chrono::Local)
        }
    };

    Ok(next_run)
}

/// Compute the next local-time epoch-ms fire time from a cron expression.
///
/// Scheduled tasks are user-facing calendar schedules, so daily/weekly/monthly
/// rules are interpreted in the machine's local timezone instead of UTC.
pub fn compute_next_run(cron_expression: &str, reference_ms: i64) -> Option<i64> {
    compute_next_run_for_timezone(cron_expression, reference_ms, chrono::Local)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution_mode::ExecutionMode;

    #[test]
    fn test_compute_next_run_accuracy() {
        let cron = "0 * * * * * *";

        let ref_ms = 1740988800000;
        let next = compute_next_run_for_timezone(cron, ref_ms, chrono::Utc).unwrap();
        assert_eq!(next, ref_ms + 60000);

        let ref_ms = 1740988799000;
        let next = compute_next_run_for_timezone(cron, ref_ms, chrono::Utc).unwrap();
        assert_eq!(next, 1740988860000);

        let ref_ms = 1740988770000;
        let next = compute_next_run_for_timezone(cron, ref_ms, chrono::Utc).unwrap();
        assert_eq!(next, 1740988800000);
    }

    // ── Backward clock jump (#3125) ─────────────────────────────────────────

    const TEN_MINUTES_MS: i64 = 10 * 60 * 1000;

    #[test]
    fn a_stored_next_run_hours_ahead_is_pulled_back_to_the_next_occurrence() {
        // The process wrote `next_run_at` nine hours ahead, then the clock
        // moved back: `*/10` must fire at the next ten-minute slot.
        let now_ms = 1740988800000;
        let stored_next_run_at = now_ms + 9 * 60 * 60 * 1000;

        let target =
            stale_future_next_run_target("*/10 * * * *", "utc", stored_next_run_at, now_ms)
                .expect("a stale future next run must be snapped");

        assert_eq!(target, now_ms + TEN_MINUTES_MS);
        assert!(target > now_ms, "the snap must not make the task due");
    }

    #[test]
    fn a_stored_next_run_that_is_already_the_next_occurrence_is_kept() {
        let now_ms = 1740988800000;
        let stored_next_run_at = now_ms + TEN_MINUTES_MS;

        assert_eq!(
            stale_future_next_run_target("*/10 * * * *", "utc", stored_next_run_at, now_ms),
            None,
            "an up-to-date next run must not be rewritten"
        );
    }

    #[test]
    fn a_due_task_is_left_alone() {
        // Forward jump or missed slots while the app was closed: the task is
        // overdue and must still fire, so its stored time stays as it is.
        let now_ms = 1740988800000;
        let stored_next_run_at = now_ms - 3 * 60 * 60 * 1000;

        assert_eq!(
            stale_future_next_run_target("*/10 * * * *", "utc", stored_next_run_at, now_ms),
            None,
            "a due task must keep its slot until it runs"
        );
    }

    #[test]
    fn an_unparseable_cron_expression_keeps_the_stored_next_run() {
        let now_ms = 1740988800000;
        assert_eq!(
            stale_future_next_run_target("not a cron", "utc", now_ms + 9 * 60 * 60 * 1000, now_ms),
            None
        );
    }

    async fn scheduled_repo(
    ) -> crate::repositories::scheduled_task_repository::SqliteScheduledTaskRepository {
        crate::lifecycle::database::register_sqlite_vec();
        let db = sea_orm::Database::connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite should connect");
        use sea_orm_migration::MigratorTrait;
        crate::migration::Migrator::up(&db, None)
            .await
            .expect("migrations should run");
        crate::repositories::scheduled_task_repository::SqliteScheduledTaskRepository::new(db)
    }

    async fn seed_recurring_task(
        repo: &crate::repositories::scheduled_task_repository::SqliteScheduledTaskRepository,
        id: &str,
        cron_expression: &str,
        next_run_at: i64,
    ) {
        use crate::repositories::scheduled_task_repository::CreateScheduledTaskParams;
        repo.create_scheduled_task(CreateScheduledTaskParams {
            id: id.to_string(),
            name: format!("task {id}"),
            task_category: crate::scheduled::TASK_CATEGORY_GLOBAL.to_string(),
            cron_expression: Some(cron_expression.to_string()),
            schedule_timezone: "utc".to_string(),
            assistant_id: "asst-test".to_string(),
            message: "tick".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: None,
            session_id: None,
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: Some(next_run_at),
        })
        .await
        .expect("seed task should insert");
    }

    #[tokio::test]
    async fn the_tick_snaps_a_stale_future_row_and_leaves_current_and_due_rows_alone() {
        let repo = scheduled_repo().await;
        let now_ms = 1740988800000;
        let stale_next_run_at = now_ms + 9 * 60 * 60 * 1000;

        seed_recurring_task(&repo, "stale", "*/10 * * * *", stale_next_run_at).await;
        seed_recurring_task(&repo, "current", "*/10 * * * *", now_ms + TEN_MINUTES_MS).await;
        seed_recurring_task(&repo, "due", "*/10 * * * *", now_ms - TEN_MINUTES_MS).await;

        reconcile_stale_future_next_runs(&repo, now_ms).await;

        let stale = repo
            .get_scheduled_task("stale")
            .await
            .expect("read stale task")
            .expect("stale task exists");
        assert_eq!(
            stale.next_run_at,
            Some(now_ms + TEN_MINUTES_MS),
            "the stale future row must be pulled back to the next occurrence"
        );

        let current = repo
            .get_scheduled_task("current")
            .await
            .expect("read current task")
            .expect("current task exists");
        assert_eq!(
            current.next_run_at,
            Some(now_ms + TEN_MINUTES_MS),
            "an up-to-date row must not change"
        );

        let due = repo
            .get_scheduled_task("due")
            .await
            .expect("read due task")
            .expect("due task exists");
        assert_eq!(
            due.next_run_at,
            Some(now_ms - TEN_MINUTES_MS),
            "a due row must keep its slot until it runs"
        );

        // The reconciled row is still due exactly once, at the next slot.
        let due_now = repo.list_due_tasks(now_ms).await.expect("due list");
        assert_eq!(due_now.len(), 1);
        assert_eq!(due_now[0].id, "due");
    }
}
