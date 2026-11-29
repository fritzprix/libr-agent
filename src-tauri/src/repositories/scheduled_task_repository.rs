//! Scheduled task repository for database operations.
//!
//! The `message` field supports `@mention` syntax (e.g. `@playbook:goal`,
//! `@skill:name`) which is expanded at execution time by `resolve_message_references`.

use crate::entity::scheduled_task::{self, Entity as ScheduledTaskEntity};
use crate::execution_mode::ExecutionMode;
use crate::scheduled::TASK_CATEGORY_SESSION;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, DatabaseConnection, DbErr, EntityTrait,
    IntoActiveModel, QueryFilter, QueryOrder, Set,
};

/// Parameters for creating a scheduled task
pub struct CreateScheduledTaskParams {
    pub id: String,
    pub name: String,
    pub task_category: String,
    pub cron_expression: Option<String>,
    pub schedule_timezone: String,
    pub assistant_id: String,
    pub message: String,
    pub execution_mode: ExecutionMode,
    pub created_by_session_id: Option<String>,
    pub session_id: Option<String>,
    pub workspace_override: Option<String>,
    pub reset_planning_state: bool,
    pub next_run_at: Option<i64>,
}

/// Parameters for updating a scheduled task
#[derive(Default)]
pub struct UpdateScheduledTaskParams {
    pub name: Option<String>,
    pub cron_expression: Option<String>,
    pub schedule_timezone: Option<String>,
    pub assistant_id: Option<String>,
    pub message: Option<String>,
    pub execution_mode: Option<ExecutionMode>,
    pub workspace_override: Option<Option<String>>,
    pub reset_planning_state: Option<bool>,
    pub enabled: Option<bool>,
    pub next_run_at: Option<Option<i64>>,
}

/// Scheduled task repository trait for abstraction and testability
#[async_trait::async_trait]
pub trait ScheduledTaskRepository: Send + Sync {
    /// Create a new scheduled task
    async fn create_scheduled_task(
        &self,
        params: CreateScheduledTaskParams,
    ) -> Result<scheduled_task::Model, DbErr>;

    /// Get a scheduled task by ID
    async fn get_scheduled_task(&self, id: &str) -> Result<Option<scheduled_task::Model>, DbErr>;

    /// List all scheduled tasks (optionally filtered by assistant)
    async fn list_scheduled_tasks(
        &self,
        assistant_id: Option<&str>,
    ) -> Result<Vec<scheduled_task::Model>, DbErr>;

    /// List enabled tasks whose next_run_at is <= the given epoch ms (due tasks)
    async fn list_due_tasks(&self, now_ms: i64) -> Result<Vec<scheduled_task::Model>, DbErr>;

    /// List enabled tasks that carry a cron expression (#3125).
    ///
    /// One-shot tasks have no cron and keep an absolute `next_run_at`, so the
    /// clock reconcile must not touch them.
    async fn list_enabled_recurring_tasks(&self) -> Result<Vec<scheduled_task::Model>, DbErr>;

    /// Pull `next_run_at` back to `next_run_at` when the stored value is later
    /// (#3125). Never moves it forward, so a due task keeps its slot and no
    /// missed occurrence is replayed. Returns true when the row changed.
    async fn snap_next_run_at_back(&self, id: &str, next_run_at: i64) -> Result<bool, DbErr>;

    /// Update mutable fields of a scheduled task
    async fn update_scheduled_task(
        &self,
        id: &str,
        params: UpdateScheduledTaskParams,
    ) -> Result<scheduled_task::Model, DbErr>;

    /// Record that a task has just run: update session_id, last_run_at, next_run_at
    async fn record_run(
        &self,
        id: &str,
        session_id: Option<String>,
        last_run_at: i64,
        next_run_at: Option<i64>,
    ) -> Result<(), DbErr>;

    /// Atomically claim this task's next execution for `run_id` (#2857).
    ///
    /// One conditional `UPDATE` carries the whole "due" decision: it grants
    /// the claim only while the row is enabled, still due (`next_run_at`
    /// <= `now_ms`), and carries no live claim — free (`run_claim_run` NULL),
    /// lapsed (`run_claim_expires_at` <= `now_ms`), or already held by
    /// `run_id` (re-entrant refresh). Two backends on one profile therefore
    /// never both fire the same due task: the loser reads
    /// `rows_affected == 0` and skips. The due re-check also closes the
    /// stale-list window — a scheduler whose `list_due_tasks` predates the
    /// winner's `record_run` (which advanced `next_run_at`) claims nothing
    /// even after the winner released. `updated_at` is left untouched:
    /// one-shot pause semantics read it as the pause timestamp.
    async fn try_claim_run(
        &self,
        id: &str,
        run_id: &str,
        now_ms: i64,
        expires_at: i64,
    ) -> Result<bool, DbErr>;

    /// Release the execution claim if `run_id` still holds it (#2857). A
    /// holder that dies before releasing loses the claim once its expiry
    /// lapses, so the next due tick can fire the task from another process.
    async fn release_run_claim(&self, id: &str, run_id: &str) -> Result<(), DbErr>;

    /// Delete a scheduled task
    async fn delete_scheduled_task(&self, id: &str) -> Result<(), DbErr>;

    /// List SESSION callbacks pinned to a session, including paused rows.
    ///
    /// Paused callbacks (`enabled = false` with a remaining `next_run_at`) are included so the
    /// session panel can resume them. Soft-disabled tombstones (`enabled = false` and
    /// `next_run_at` null) are omitted. The runner deletes completed one-shots and orphaned
    /// callbacks instead of leaving those tombstones.
    async fn list_session_scheduled_tasks(
        &self,
        session_id: &str,
    ) -> Result<Vec<scheduled_task::Model>, DbErr>;

    /// Delete SESSION callbacks pinned to any of the given session IDs
    async fn delete_session_scheduled_tasks(&self, session_ids: &[&str]) -> Result<u64, DbErr>;
}

// ─── SQLite implementation ───────────────────────────────────────────────────

#[derive(Debug)]
pub struct SqliteScheduledTaskRepository {
    db: DatabaseConnection,
}

impl SqliteScheduledTaskRepository {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    async fn fetch_task(&self, id: &str) -> Result<scheduled_task::ActiveModel, DbErr> {
        ScheduledTaskEntity::find_by_id(id)
            .one(&self.db)
            .await?
            .ok_or_else(|| DbErr::RecordNotFound(format!("ScheduledTask {id} not found")))
            .map(|t| t.into_active_model())
    }
}

#[async_trait::async_trait]
impl ScheduledTaskRepository for SqliteScheduledTaskRepository {
    async fn create_scheduled_task(
        &self,
        params: CreateScheduledTaskParams,
    ) -> Result<scheduled_task::Model, DbErr> {
        let now = chrono::Utc::now().timestamp_millis();
        let model = scheduled_task::ActiveModel {
            id: Set(params.id),
            name: Set(params.name),
            task_category: Set(params.task_category),
            cron_expression: Set(params.cron_expression),
            schedule_timezone: Set(params.schedule_timezone),
            assistant_id: Set(params.assistant_id),
            message: Set(params.message),
            execution_mode: Set(params.execution_mode.as_str().to_string()),
            created_by_session_id: Set(params.created_by_session_id),
            session_id: Set(params.session_id),
            workspace_override: Set(params.workspace_override),
            reset_planning_state: Set(params.reset_planning_state),
            enabled: Set(true),
            last_run_at: Set(None),
            next_run_at: Set(params.next_run_at),
            run_claim_run: Set(None),
            run_claim_expires_at: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
        };
        model.insert(&self.db).await
    }

    async fn get_scheduled_task(&self, id: &str) -> Result<Option<scheduled_task::Model>, DbErr> {
        ScheduledTaskEntity::find_by_id(id).one(&self.db).await
    }

    async fn list_scheduled_tasks(
        &self,
        assistant_id: Option<&str>,
    ) -> Result<Vec<scheduled_task::Model>, DbErr> {
        let query = ScheduledTaskEntity::find()
            .order_by_asc(scheduled_task::Column::CreatedAt)
            .order_by_asc(scheduled_task::Column::Id);

        if let Some(aid) = assistant_id {
            query
                .filter(scheduled_task::Column::AssistantId.eq(aid))
                .all(&self.db)
                .await
        } else {
            query.all(&self.db).await
        }
    }

    async fn list_due_tasks(&self, now_ms: i64) -> Result<Vec<scheduled_task::Model>, DbErr> {
        ScheduledTaskEntity::find()
            .filter(scheduled_task::Column::Enabled.eq(true))
            .filter(scheduled_task::Column::NextRunAt.lte(now_ms))
            .order_by_asc(scheduled_task::Column::NextRunAt)
            .order_by_asc(scheduled_task::Column::CreatedAt)
            .order_by_asc(scheduled_task::Column::Id)
            .all(&self.db)
            .await
    }

    async fn list_enabled_recurring_tasks(&self) -> Result<Vec<scheduled_task::Model>, DbErr> {
        ScheduledTaskEntity::find()
            .filter(scheduled_task::Column::Enabled.eq(true))
            .filter(scheduled_task::Column::CronExpression.is_not_null())
            .order_by_asc(scheduled_task::Column::CreatedAt)
            .order_by_asc(scheduled_task::Column::Id)
            .all(&self.db)
            .await
    }

    async fn snap_next_run_at_back(&self, id: &str, next_run_at: i64) -> Result<bool, DbErr> {
        let result = ScheduledTaskEntity::update_many()
            .col_expr(scheduled_task::Column::NextRunAt, Expr::value(next_run_at))
            .col_expr(
                scheduled_task::Column::UpdatedAt,
                Expr::value(chrono::Utc::now().timestamp_millis()),
            )
            .filter(scheduled_task::Column::Id.eq(id))
            .filter(scheduled_task::Column::Enabled.eq(true))
            // Backward only: another scheduler on this profile may have just
            // advanced the row while we were computing the target.
            .filter(scheduled_task::Column::NextRunAt.gt(next_run_at))
            .exec(&self.db)
            .await?;
        Ok(result.rows_affected == 1)
    }

    async fn update_scheduled_task(
        &self,
        id: &str,
        params: UpdateScheduledTaskParams,
    ) -> Result<scheduled_task::Model, DbErr> {
        let mut active = self.fetch_task(id).await?;
        let now = chrono::Utc::now().timestamp_millis();

        if let Some(v) = params.name {
            active.name = Set(v);
        }
        if let Some(v) = params.cron_expression {
            active.cron_expression = Set(Some(v));
        }
        if let Some(v) = params.schedule_timezone {
            active.schedule_timezone = Set(v);
        }
        if let Some(v) = params.assistant_id {
            active.assistant_id = Set(v);
        }
        if let Some(v) = params.message {
            active.message = Set(v);
        }
        if let Some(mode) = params.execution_mode {
            active.execution_mode = Set(mode.as_str().to_string());
        }
        if let Some(v) = params.workspace_override {
            active.workspace_override = Set(v);
        }
        if let Some(v) = params.reset_planning_state {
            active.reset_planning_state = Set(v);
        }
        if let Some(v) = params.enabled {
            active.enabled = Set(v);
        }
        if let Some(v) = params.next_run_at {
            active.next_run_at = Set(v);
        }
        active.updated_at = Set(now);

        active.update(&self.db).await
    }

    async fn record_run(
        &self,
        id: &str,
        session_id: Option<String>,
        last_run_at: i64,
        next_run_at: Option<i64>,
    ) -> Result<(), DbErr> {
        let mut active = self.fetch_task(id).await?;
        let now = chrono::Utc::now().timestamp_millis();

        if session_id.is_some() {
            active.session_id = Set(session_id);
        }
        active.last_run_at = Set(Some(last_run_at));
        active.next_run_at = Set(next_run_at);
        active.updated_at = Set(now);

        active.update(&self.db).await?;
        Ok(())
    }

    async fn try_claim_run(
        &self,
        id: &str,
        run_id: &str,
        now_ms: i64,
        expires_at: i64,
    ) -> Result<bool, DbErr> {
        let result = ScheduledTaskEntity::update_many()
            .col_expr(scheduled_task::Column::RunClaimRun, Expr::value(run_id))
            .col_expr(
                scheduled_task::Column::RunClaimExpiresAt,
                Expr::value(expires_at),
            )
            .filter(scheduled_task::Column::Id.eq(id))
            // The claim carries the whole due decision (#2857 G1.1): a row
            // that `record_run` already advanced, or that was disabled in
            // the meantime, claims nothing even after the holder released.
            .filter(scheduled_task::Column::Enabled.eq(true))
            .filter(scheduled_task::Column::NextRunAt.lte(now_ms))
            .filter(
                Condition::any()
                    .add(scheduled_task::Column::RunClaimRun.is_null())
                    // The holder may refresh its own live claim (re-entrant).
                    .add(scheduled_task::Column::RunClaimRun.eq(run_id))
                    // A row with a holder but no expiry is unreadable state:
                    // treat it as free so a corrupt claim self-heals.
                    .add(scheduled_task::Column::RunClaimExpiresAt.is_null())
                    .add(scheduled_task::Column::RunClaimExpiresAt.lte(now_ms)),
            )
            .exec(&self.db)
            .await?;
        Ok(result.rows_affected == 1)
    }

    async fn release_run_claim(&self, id: &str, run_id: &str) -> Result<(), DbErr> {
        ScheduledTaskEntity::update_many()
            .col_expr(
                scheduled_task::Column::RunClaimRun,
                Expr::value(None::<String>),
            )
            .col_expr(
                scheduled_task::Column::RunClaimExpiresAt,
                Expr::value(None::<i64>),
            )
            .filter(scheduled_task::Column::Id.eq(id))
            .filter(scheduled_task::Column::RunClaimRun.eq(run_id))
            .exec(&self.db)
            .await?;
        Ok(())
    }

    async fn delete_scheduled_task(&self, id: &str) -> Result<(), DbErr> {
        ScheduledTaskEntity::delete_by_id(id).exec(&self.db).await?;
        Ok(())
    }

    async fn list_session_scheduled_tasks(
        &self,
        session_id: &str,
    ) -> Result<Vec<scheduled_task::Model>, DbErr> {
        ScheduledTaskEntity::find()
            .filter(scheduled_task::Column::TaskCategory.eq(TASK_CATEGORY_SESSION))
            .filter(scheduled_task::Column::SessionId.eq(session_id))
            .filter(
                Condition::any()
                    .add(scheduled_task::Column::Enabled.eq(true))
                    .add(scheduled_task::Column::NextRunAt.is_not_null()),
            )
            .order_by_desc(scheduled_task::Column::Enabled)
            .order_by_asc(scheduled_task::Column::NextRunAt)
            .order_by_asc(scheduled_task::Column::CreatedAt)
            .order_by_asc(scheduled_task::Column::Id)
            .all(&self.db)
            .await
    }

    async fn delete_session_scheduled_tasks(&self, session_ids: &[&str]) -> Result<u64, DbErr> {
        if session_ids.is_empty() {
            return Ok(0);
        }

        let result = ScheduledTaskEntity::delete_many()
            .filter(scheduled_task::Column::TaskCategory.eq(TASK_CATEGORY_SESSION))
            .filter(scheduled_task::Column::SessionId.is_in(session_ids.iter().copied()))
            .exec(&self.db)
            .await?;

        Ok(result.rows_affected)
    }
}
