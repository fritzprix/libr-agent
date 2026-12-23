use sea_orm_migration::prelude::*;

/// P2P known peers (#3658).
///
/// One row per paired device. `node_id` is the peer's Ed25519 public key.
/// `last_known_addrs` holds a JSON array of socket addresses as text, the
/// same convention as `sessions.docker_config_json`. `paired_at` and
/// `last_seen_at` are Unix milliseconds.
#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if manager.has_table(KnownPeers::Table.to_string()).await? {
            return Ok(());
        }

        manager
            .create_table(
                Table::create()
                    .table(KnownPeers::Table)
                    .col(
                        ColumnDef::new(KnownPeers::NodeId)
                            .string()
                            .not_null()
                            .primary_key(),
                    )
                    .col(ColumnDef::new(KnownPeers::Name).string().not_null())
                    .col(ColumnDef::new(KnownPeers::Platform).string().not_null())
                    .col(
                        ColumnDef::new(KnownPeers::LastKnownAddrs)
                            .string()
                            .not_null(),
                    )
                    .col(ColumnDef::new(KnownPeers::RelayUrl).string().null())
                    .col(
                        ColumnDef::new(KnownPeers::PairedAt)
                            .big_integer()
                            .not_null(),
                    )
                    .col(
                        ColumnDef::new(KnownPeers::LastSeenAt)
                            .big_integer()
                            .not_null(),
                    )
                    .to_owned(),
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if !manager.has_table(KnownPeers::Table.to_string()).await? {
            return Ok(());
        }

        manager
            .drop_table(Table::drop().table(KnownPeers::Table).to_owned())
            .await
    }
}

#[derive(DeriveIden)]
enum KnownPeers {
    #[sea_orm(iden = "known_peers")]
    Table,
    NodeId,
    Name,
    Platform,
    LastKnownAddrs,
    RelayUrl,
    PairedAt,
    LastSeenAt,
}
