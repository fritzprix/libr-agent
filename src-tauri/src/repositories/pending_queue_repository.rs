use super::error::DbError;
use crate::entity::pending_queue;
use crate::models::pending::PendingTier;
use async_trait::async_trait;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter,
    QueryOrder, Set, Statement, TransactionTrait,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingQueueEntry {
    pub message_id: String,
    pub session_id: String,
    pub created_at: i64,
    pub queue_seq: i64,
    /// Waiting tier (#3804); Tier 1 (`Idle`) is the default.
    pub tier: PendingTier,
}

#[async_trait]
pub trait PendingQueueRepository: Send + Sync {
    /// Allocate the next monotonic queue_seq and insert.
    async fn enqueue(
        &self,
        session_id: &str,
        message_id: &str,
        created_at: i64,
    ) -> Result<PendingQueueEntry, DbError>;

    /// Re-insert with an existing queue_seq (failure recovery / restore).
    /// The tier must be the original row's tier so a restore never re-tiers.
    async fn enqueue_with_seq(
        &self,
        session_id: &str,
        message_id: &str,
        created_at: i64,
        queue_seq: i64,
        tier: PendingTier,
    ) -> Result<(), DbError>;

    /// Allocate the next monotonic queue_seq and insert with an explicit tier.
    async fn enqueue_with_tier(
        &self,
        session_id: &str,
        message_id: &str,
        created_at: i64,
        tier: PendingTier,
    ) -> Result<(), DbError>;

    /// Promote/demote a waiting row (#3804). Returns true when the index row
    /// existed; false when the prompt was already claimed or cancelled.
    async fn update_tier(&self, message_id: &str, tier: PendingTier) -> Result<bool, DbError>;

    async fn list_by_session(&self, session_id: &str) -> Result<Vec<PendingQueueEntry>, DbError>;

    async fn get(&self, message_id: &str) -> Result<Option<PendingQueueEntry>, DbError>;

    /// Remove index row and return it (for claim/cancel that must preserve seq).
    async fn remove_returning(
        &self,
        message_id: &str,
    ) -> Result<Option<PendingQueueEntry>, DbError>;

    async fn remove(&self, message_id: &str) -> Result<(), DbError>;

    /// Atomically drop the index row and the backing messages row.
    async fn remove_index_and_message(
        &self,
        message_id: &str,
    ) -> Result<Option<PendingQueueEntry>, DbError>;

    /// Atomically upsert the merged keeper message, delete absorbed message rows
    /// (cascade-clears their pending_queue rows), and remove the keeper index row.
    async fn commit_merged_claim(
        &self,
        keeper: &crate::models::chat::Message,
        absorbed_message_ids: &[String],
    ) -> Result<(), DbError>;

    async fn remove_all_for_session(&self, session_id: &str) -> Result<Vec<String>, DbError>;

    /// Drop index rows whose message no longer exists.
    async fn delete_orphans_for_session(&self, session_id: &str) -> Result<u64, DbError>;
}

#[derive(Debug, Clone)]
pub struct SqlitePendingQueueRepository {
    db: DatabaseConnection,
}

impl SqlitePendingQueueRepository {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    fn model_to_entry(model: pending_queue::Model) -> PendingQueueEntry {
        PendingQueueEntry {
            message_id: model.message_id,
            session_id: model.session_id,
            created_at: model.created_at,
            queue_seq: model.queue_seq,
            tier: PendingTier::from_db(model.tier),
        }
    }
}

#[async_trait]
impl PendingQueueRepository for SqlitePendingQueueRepository {
    async fn enqueue(
        &self,
        session_id: &str,
        message_id: &str,
        created_at: i64,
    ) -> Result<PendingQueueEntry, DbError> {
        let stmt = Statement::from_sql_and_values(
            self.db.get_database_backend(),
            r#"
            INSERT INTO pending_queue (message_id, session_id, created_at, queue_seq)
            VALUES (?, ?, ?, (SELECT COALESCE(MAX(queue_seq), 0) + 1 FROM pending_queue))
            RETURNING message_id, session_id, created_at, queue_seq, tier
            "#,
            [message_id.into(), session_id.into(), created_at.into()],
        );
        let model = pending_queue::Entity::find()
            .from_raw_sql(stmt)
            .one(&self.db)
            .await?
            .ok_or_else(|| {
                DbError::SeaOrmQueryFailed(sea_orm::DbErr::Custom(
                    "Failed to insert pending queue entry".to_string(),
                ))
            })?;
        Ok(Self::model_to_entry(model))
    }

    async fn enqueue_with_seq(
        &self,
        session_id: &str,
        message_id: &str,
        created_at: i64,
        queue_seq: i64,
        tier: PendingTier,
    ) -> Result<(), DbError> {
        let model = pending_queue::ActiveModel {
            message_id: Set(message_id.to_string()),
            session_id: Set(session_id.to_string()),
            created_at: Set(created_at),
            queue_seq: Set(queue_seq),
            tier: Set(tier.as_db()),
        };
        model.insert(&self.db).await?;
        Ok(())
    }

    async fn enqueue_with_tier(
        &self,
        session_id: &str,
        message_id: &str,
        created_at: i64,
        tier: PendingTier,
    ) -> Result<(), DbError> {
        let stmt = Statement::from_sql_and_values(
            self.db.get_database_backend(),
            r#"
            INSERT INTO pending_queue (message_id, session_id, created_at, queue_seq, tier)
            VALUES (?, ?, ?, (SELECT COALESCE(MAX(queue_seq), 0) + 1 FROM pending_queue), ?)
            "#,
            [
                message_id.into(),
                session_id.into(),
                created_at.into(),
                tier.as_db().into(),
            ],
        );
        self.db.execute(stmt).await?;
        Ok(())
    }

    async fn update_tier(&self, message_id: &str, tier: PendingTier) -> Result<bool, DbError> {
        let result = self
            .db
            .execute(Statement::from_sql_and_values(
                self.db.get_database_backend(),
                r#"
                UPDATE pending_queue SET tier = ? WHERE message_id = ?
                "#,
                [tier.as_db().into(), message_id.into()],
            ))
            .await?;
        Ok(result.rows_affected() > 0)
    }

    async fn list_by_session(&self, session_id: &str) -> Result<Vec<PendingQueueEntry>, DbError> {
        let rows = pending_queue::Entity::find()
            .filter(pending_queue::Column::SessionId.eq(session_id))
            // Tier 2 ahead of Tier 1, FIFO within each tier (#3804).
            .order_by_desc(pending_queue::Column::Tier)
            .order_by_asc(pending_queue::Column::QueueSeq)
            .all(&self.db)
            .await?;

        Ok(rows.into_iter().map(Self::model_to_entry).collect())
    }

    async fn get(&self, message_id: &str) -> Result<Option<PendingQueueEntry>, DbError> {
        let row = pending_queue::Entity::find_by_id(message_id.to_string())
            .one(&self.db)
            .await?;
        Ok(row.map(Self::model_to_entry))
    }

    async fn remove_returning(
        &self,
        message_id: &str,
    ) -> Result<Option<PendingQueueEntry>, DbError> {
        let stmt = Statement::from_sql_and_values(
            self.db.get_database_backend(),
            r#"
            DELETE FROM pending_queue
            WHERE message_id = ?
            RETURNING message_id, session_id, created_at, queue_seq, tier
            "#,
            [message_id.into()],
        );
        let row = pending_queue::Entity::find()
            .from_raw_sql(stmt)
            .one(&self.db)
            .await?;
        Ok(row.map(Self::model_to_entry))
    }

    async fn remove(&self, message_id: &str) -> Result<(), DbError> {
        pending_queue::Entity::delete_by_id(message_id.to_string())
            .exec(&self.db)
            .await?;
        Ok(())
    }

    async fn remove_index_and_message(
        &self,
        message_id: &str,
    ) -> Result<Option<PendingQueueEntry>, DbError> {
        let txn = self.db.begin().await?;
        let stmt = Statement::from_sql_and_values(
            txn.get_database_backend(),
            r#"
            DELETE FROM pending_queue
            WHERE message_id = ?
            RETURNING message_id, session_id, created_at, queue_seq, tier
            "#,
            [message_id.into()],
        );
        let row = pending_queue::Entity::find()
            .from_raw_sql(stmt)
            .one(&txn)
            .await?;
        let Some(model) = row else {
            txn.commit().await?;
            return Ok(None);
        };
        crate::entity::message::Entity::delete_by_id(message_id.to_string())
            .exec(&txn)
            .await?;
        txn.commit().await?;
        Ok(Some(Self::model_to_entry(model)))
    }

    async fn commit_merged_claim(
        &self,
        keeper: &crate::models::chat::Message,
        absorbed_message_ids: &[String],
    ) -> Result<(), DbError> {
        use crate::repositories::message_repository::SqliteMessageRepository;
        use sea_orm::EntityTrait;

        let txn = self.db.begin().await?;

        let active_model = SqliteMessageRepository::message_to_active_model(keeper)?;
        crate::entity::message::Entity::insert(active_model)
            .on_conflict(SqliteMessageRepository::get_upsert_on_conflict())
            .exec(&txn)
            .await?;

        if !absorbed_message_ids.is_empty() {
            crate::entity::message::Entity::delete_many()
                .filter(
                    crate::entity::message::Column::Id.is_in(absorbed_message_ids.iter().cloned()),
                )
                .exec(&txn)
                .await?;
        }

        SqliteMessageRepository::update_session_last_message_at(
            &txn,
            &keeper.session_id,
            keeper.created_at,
        )
        .await?;

        let mut all_claimed_ids = vec![keeper.id.clone()];
        all_claimed_ids.extend(absorbed_message_ids.iter().cloned());

        pending_queue::Entity::delete_many()
            .filter(pending_queue::Column::MessageId.is_in(all_claimed_ids))
            .exec(&txn)
            .await?;

        txn.commit().await?;
        Ok(())
    }

    async fn remove_all_for_session(&self, session_id: &str) -> Result<Vec<String>, DbError> {
        let entries = self.list_by_session(session_id).await?;
        let ids: Vec<String> = entries.into_iter().map(|e| e.message_id).collect();
        if !ids.is_empty() {
            pending_queue::Entity::delete_many()
                .filter(pending_queue::Column::SessionId.eq(session_id))
                .exec(&self.db)
                .await?;
        }
        Ok(ids)
    }

    async fn delete_orphans_for_session(&self, session_id: &str) -> Result<u64, DbError> {
        let result = self
            .db
            .execute(Statement::from_sql_and_values(
                self.db.get_database_backend(),
                r#"
                DELETE FROM pending_queue
                WHERE session_id = ?
                  AND message_id NOT IN (SELECT id FROM messages)
                "#,
                [session_id.into()],
            ))
            .await?;
        Ok(result.rows_affected())
    }
}
