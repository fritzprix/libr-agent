use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_orm::{ConnectionTrait, Statement};

/// #3265: sessions owned by a global scheduled task used to be stored with a
/// colored "⏰ " emoji name prefix. The emoji does not match the monochrome
/// sidebar icons and leaks into rename, search, and copy. New sessions store
/// the plain task name (see `scheduled/runner/global_exec.rs`); this migration
/// removes the one-time prefix from existing task-owned sessions.
///
/// Only sessions referenced by `scheduled_tasks.session_id` are touched, so a
/// human session that happens to be named "⏰ something" keeps its name.
#[derive(DeriveMigrationName)]
pub struct Migration;

/// "⏰" is one SQLite character (valid UTF-8 text), so `SUBSTR(name, 3)`
/// drops the emoji and the space after it.
const STRIP_PREFIX_SQL: &str = r#"
UPDATE sessions
SET name = SUBSTR(name, 3)
WHERE name LIKE '⏰ %'
  AND id IN (
    SELECT session_id FROM scheduled_tasks WHERE session_id IS NOT NULL
  );
"#;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        let backend = manager.get_database_backend();
        db.execute(Statement::from_string(
            backend,
            STRIP_PREFIX_SQL.to_string(),
        ))
        .await?;
        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        // The prefix is removed on purpose; re-adding it would reintroduce #3265.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm_migration::sea_orm::{Database, DatabaseConnection, DbBackend};

    async fn setup_old_db() -> DatabaseConnection {
        let db = Database::connect("sqlite::memory:").await.expect("connect");
        for sql in [
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, name TEXT)",
            "CREATE TABLE scheduled_tasks (id TEXT PRIMARY KEY, session_id TEXT)",
        ] {
            db.execute(Statement::from_string(DbBackend::Sqlite, sql.to_string()))
                .await
                .expect("create table");
        }
        db
    }

    async fn insert(
        db: &DatabaseConnection,
        sql: &str,
        values: Vec<sea_orm_migration::sea_orm::Value>,
    ) {
        db.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            sql.to_string(),
            values,
        ))
        .await
        .expect("insert");
    }

    async fn name_of(db: &DatabaseConnection, id: &str) -> Option<String> {
        let row = db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT name FROM sessions WHERE id = $1",
                vec![id.into()],
            ))
            .await
            .expect("query")
            .expect("row")
            .try_get("", "name")
            .expect("cast");
        row
    }

    #[tokio::test]
    async fn up_strips_prefix_only_for_task_owned_sessions() {
        let db = setup_old_db().await;
        insert(
            &db,
            "INSERT INTO sessions (id, name) VALUES ($1, $2)",
            vec!["owned".into(), Some("⏰ Daily report").into()],
        )
        .await;
        insert(
            &db,
            "INSERT INTO sessions (id, name) VALUES ($1, $2)",
            vec!["owned-plain".into(), Some("Nightly sync").into()],
        )
        .await;
        insert(
            &db,
            "INSERT INTO sessions (id, name) VALUES ($1, $2)",
            vec!["human".into(), Some("⏰ My own note").into()],
        )
        .await;
        insert(
            &db,
            "INSERT INTO sessions (id, name) VALUES ($1, NULL)",
            vec!["null-name".into()],
        )
        .await;
        insert(
            &db,
            "INSERT INTO scheduled_tasks (id, session_id) VALUES ($1, $2)",
            vec!["task-1".into(), Some("owned").into()],
        )
        .await;

        let manager = SchemaManager::new(&db);
        Migration.up(&manager).await.expect("migration up");

        assert_eq!(name_of(&db, "owned").await.as_deref(), Some("Daily report"));
        assert_eq!(
            name_of(&db, "owned-plain").await.as_deref(),
            Some("Nightly sync")
        );
        assert_eq!(
            name_of(&db, "human").await.as_deref(),
            Some("⏰ My own note"),
            "a human session must keep its name"
        );
        assert_eq!(name_of(&db, "null-name").await, None);
    }
}
