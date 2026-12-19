use crate::helpers::column_exists;
use sea_orm_migration::prelude::*;

/// Session-scoped tool configuration override (#3517).
///
/// `tool__selectTools` lets the user pick the builtin services and MCP servers
/// for one session without editing the assistant template. The chosen lists
/// live here as JSON (`SessionToolOverride`), the same shape as
/// `docker_config_json`: a nullable text column, written only by
/// `update_session_tool_override` and preserved by `upsert_session`.
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if !column_exists(manager, "sessions", "tool_config_override_json").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(Sessions::Table)
                        .add_column(
                            ColumnDef::new(Sessions::ToolConfigOverrideJson)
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
        if column_exists(manager, "sessions", "tool_config_override_json").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(Sessions::Table)
                        .drop_column(Sessions::ToolConfigOverrideJson)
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
    ToolConfigOverrideJson,
}
