use crate::helpers::column_exists;
use sea_orm_migration::prelude::*;

/// Two-tier pending queue (#3804).
///
/// `tier` splits queued user prompts submitted during an active workflow:
/// `1` (`idle`, the default) stays queued until the workflow finishes and is
/// claimed by the finish continuation; `2` (`immediate`) is claimed at the
/// start of the next LLM turn (the pre-#3804 behavior). Existing rows keep
/// the non-intrusive default.
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if !column_exists(manager, "pending_queue", "tier").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(PendingQueue::Table)
                        .add_column(
                            ColumnDef::new(PendingQueue::Tier)
                                .integer()
                                .not_null()
                                .default(1),
                        )
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if column_exists(manager, "pending_queue", "tier").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(PendingQueue::Table)
                        .drop_column(PendingQueue::Tier)
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }
}

#[derive(DeriveIden)]
enum PendingQueue {
    #[sea_orm(iden = "pending_queue")]
    Table,
    Tier,
}
