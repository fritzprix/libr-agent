use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_orm::{ConnectionTrait, Statement};

/// Remove exact duplicate playbook rows created by repeated `createPlaybook` calls
/// with identical `(assistant_id, goal, initial_command, workflow, success_criteria,
/// default_target_session)`. For each duplicate group, keep the bookmarked row (if any)
/// or the most recently updated/created row.
#[derive(DeriveMigrationName)]
pub struct Migration;

const DEDUPLICATE_PLAYBOOKS_SQL: &str = r#"
DELETE FROM playbooks
WHERE rowid IN (
    SELECT rowid FROM (
        SELECT
            rowid,
            ROW_NUMBER() OVER (
                PARTITION BY
                    assistant_id,
                    goal,
                    COALESCE(initial_command, ''),
                    workflow,
                    COALESCE(success_criteria, ''),
                    COALESCE(default_target_session, '')
                ORDER BY
                    is_bookmarked DESC,
                    updated_at DESC,
                    created_at DESC,
                    id DESC
            ) AS rn
        FROM playbooks
    )
    WHERE rn > 1
);
"#;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        let backend = manager.get_database_backend();
        db.execute(Statement::from_string(
            backend,
            DEDUPLICATE_PLAYBOOKS_SQL.to_string(),
        ))
        .await?;
        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        // Duplicate rows are removed on purpose; restoring them is not meaningful.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm_migration::sea_orm::{Database, DatabaseConnection, DbBackend};

    async fn setup_db() -> DatabaseConnection {
        let db = Database::connect("sqlite::memory:").await.expect("connect");
        db.execute(Statement::from_string(
            DbBackend::Sqlite,
            r#"
            CREATE TABLE playbooks (
                id TEXT NOT NULL,
                assistant_id TEXT NOT NULL,
                goal TEXT NOT NULL,
                initial_command TEXT,
                workflow TEXT NOT NULL,
                success_criteria TEXT,
                default_target_session TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                is_bookmarked BOOLEAN NOT NULL DEFAULT 0,
                PRIMARY KEY (id, assistant_id)
            )
            "#
            .to_string(),
        ))
        .await
        .expect("create playbooks table");
        db
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_playbook(
        db: &DatabaseConnection,
        id: &str,
        assistant_id: &str,
        goal: &str,
        workflow: &str,
        default_target_session: Option<&str>,
        created_at: i64,
        updated_at: i64,
        is_bookmarked: bool,
    ) {
        db.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO playbooks (id, assistant_id, goal, workflow, default_target_session, created_at, updated_at, is_bookmarked) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            vec![
                id.into(),
                assistant_id.into(),
                goal.into(),
                workflow.into(),
                default_target_session.into(),
                created_at.into(),
                updated_at.into(),
                is_bookmarked.into(),
            ],
        ))
        .await
        .expect("insert playbook");
    }

    async fn remaining_ids(db: &DatabaseConnection) -> Vec<String> {
        let rows = db
            .query_all(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT id FROM playbooks ORDER BY id ASC".to_string(),
            ))
            .await
            .expect("query ids");
        rows.into_iter()
            .map(|r| r.try_get("", "id").expect("id"))
            .collect()
    }

    #[tokio::test]
    async fn up_deduplicates_exact_duplicates_keeping_bookmarked_or_latest() {
        let db = setup_db().await;
        let pin = Some(r#"{"mode":"pin","sessionId":"sess-1"}"#);

        // Group 1: 3 exact duplicates; oldest is bookmarked -> keep bookmarked ("pb-1")
        insert_playbook(&db, "pb-1", "asst-1", "Fix bug", "[]", pin, 100, 100, true).await;
        insert_playbook(&db, "pb-2", "asst-1", "Fix bug", "[]", pin, 200, 200, false).await;
        insert_playbook(&db, "pb-3", "asst-1", "Fix bug", "[]", pin, 300, 300, false).await;

        // Group 2: 2 exact duplicates with NULL pin; none bookmarked -> keep latest ("pb-5")
        insert_playbook(&db, "pb-4", "asst-1", "Ship", "[]", None, 100, 100, false).await;
        insert_playbook(&db, "pb-5", "asst-1", "Ship", "[]", None, 200, 250, false).await;

        // Distinct rows: different assistant and different pin must be preserved
        insert_playbook(&db, "pb-6", "asst-2", "Fix bug", "[]", pin, 100, 100, false).await;
        insert_playbook(
            &db, "pb-7", "asst-1", "Fix bug", "[]", None, 100, 100, false,
        )
        .await;

        let manager = SchemaManager::new(&db);
        Migration.up(&manager).await.expect("migration up");

        assert_eq!(
            remaining_ids(&db).await,
            vec!["pb-1", "pb-5", "pb-6", "pb-7"]
        );
    }
}
