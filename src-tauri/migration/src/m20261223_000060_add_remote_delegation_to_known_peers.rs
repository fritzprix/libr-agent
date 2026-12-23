use crate::helpers::column_exists;
use sea_orm_migration::prelude::*;

/// Per-peer remote Session API permissions (#3659).
///
/// `allow_remote_delegation` is the master switch: while false, every remote
/// Session API request from this peer is refused (default-deny).
/// `max_execution_mode` caps the execution mode a remote `create_session` may
/// request (`normal` | `yolo` | `unsafe`, ordered). `workspace_root` optionally
/// limits remote `create_session` workspace paths to one directory.
///
/// SQLite allows one column per ALTER statement, so each column gets its own
/// `alter_table` (the repository's established pattern).
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if !column_exists(manager, "known_peers", "allow_remote_delegation").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(KnownPeers::Table)
                        .add_column(
                            ColumnDef::new(KnownPeers::AllowRemoteDelegation)
                                .boolean()
                                .not_null()
                                .default(false),
                        )
                        .to_owned(),
                )
                .await?;
        }
        if !column_exists(manager, "known_peers", "max_execution_mode").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(KnownPeers::Table)
                        .add_column(
                            ColumnDef::new(KnownPeers::MaxExecutionMode)
                                .string()
                                .not_null()
                                .default("normal"),
                        )
                        .to_owned(),
                )
                .await?;
        }
        if !column_exists(manager, "known_peers", "workspace_root").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(KnownPeers::Table)
                        .add_column(ColumnDef::new(KnownPeers::WorkspaceRoot).string().null())
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if column_exists(manager, "known_peers", "allow_remote_delegation").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(KnownPeers::Table)
                        .drop_column(KnownPeers::AllowRemoteDelegation)
                        .to_owned(),
                )
                .await?;
        }
        if column_exists(manager, "known_peers", "max_execution_mode").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(KnownPeers::Table)
                        .drop_column(KnownPeers::MaxExecutionMode)
                        .to_owned(),
                )
                .await?;
        }
        if column_exists(manager, "known_peers", "workspace_root").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(KnownPeers::Table)
                        .drop_column(KnownPeers::WorkspaceRoot)
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }
}

#[derive(DeriveIden)]
enum KnownPeers {
    #[sea_orm(iden = "known_peers")]
    Table,
    AllowRemoteDelegation,
    MaxExecutionMode,
    WorkspaceRoot,
}
