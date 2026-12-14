use crate::helpers::column_exists;
use sea_orm_migration::prelude::*;

/// Stored preflight token metrics for a session (#3526).
///
/// The status bar's context gauge is fed by `PreflightTokenMetricsUpdated`,
/// which is emitted per request and was never persisted, so every session
/// switch or app restart painted `—` until the next message. The agent writes
/// the latest `PreflightTokenMetrics` here as JSON, `agent_open_session`
/// returns it, and a history reset clears it.
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if !column_exists(manager, "sessions", "last_preflight_token_metrics").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(Sessions::Table)
                        .add_column(
                            ColumnDef::new(Sessions::LastPreflightTokenMetrics)
                                .text()
                                .null(),
                        )
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if column_exists(manager, "sessions", "last_preflight_token_metrics").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(Sessions::Table)
                        .drop_column(Sessions::LastPreflightTokenMetrics)
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }
}

#[derive(DeriveIden)]
enum Sessions {
    #[sea_orm(iden = "sessions")]
    Table,
    LastPreflightTokenMetrics,
}
