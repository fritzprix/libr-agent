use crate::helpers::column_exists;
use sea_orm_migration::prelude::*;

/// Remote Session API session ownership (#3659).
///
/// `remote_node_id` records the P2P peer that created this session over the
/// remote Session API. Only that peer may send messages to it or read, page,
/// or terminate it remotely; local (HTTP/GUI) sessions keep `NULL`. Written
/// only by the remote session API ownership writer and preserved by
/// `upsert_session`.
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if !column_exists(manager, "sessions", "remote_node_id").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(Sessions::Table)
                        .add_column(ColumnDef::new(Sessions::RemoteNodeId).string().null())
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if column_exists(manager, "sessions", "remote_node_id").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(Sessions::Table)
                        .drop_column(Sessions::RemoteNodeId)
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
    RemoteNodeId,
}
