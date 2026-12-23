use super::error::DbError;
use crate::entity::known_peer;
use async_trait::async_trait;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, NotSet, QueryFilter,
    QueryOrder, Set,
};

/// P2P known-peers repository (#3658).
///
/// `last_known_addrs` is passed through as the JSON array text stored in
/// the column; callers own (de)serialization.
#[async_trait]
pub trait KnownPeersRepository: Send + Sync {
    /// All paired peers, newest `paired_at` first.
    async fn list(&self) -> Result<Vec<known_peer::Model>, DbError>;

    /// The peer with this node ID, if paired.
    async fn get(&self, node_id: &str) -> Result<Option<known_peer::Model>, DbError>;

    /// Insert a paired peer; fails when the node ID is already paired.
    async fn insert(&self, peer: known_peer::ActiveModel) -> Result<known_peer::Model, DbError>;

    /// Refresh contact info after a successful connection: `last_seen_at`,
    /// `last_known_addrs`, and `relay_url`. Never touches the remote
    /// delegation permissions (#3659).
    async fn update_contact(
        &self,
        node_id: &str,
        last_seen_at: i64,
        last_known_addrs: &str,
        relay_url: Option<&str>,
    ) -> Result<(), DbError>;

    /// Update the remote Session API permissions of a paired peer (#3659):
    /// the delegation switch, the execution mode ceiling, and the optional
    /// workspace path limit.
    async fn update_permissions(
        &self,
        node_id: &str,
        allow_remote_delegation: bool,
        max_execution_mode: &str,
        workspace_root: Option<&str>,
    ) -> Result<(), DbError>;

    /// Forget a peer; a no-op when the node ID is not paired.
    async fn delete(&self, node_id: &str) -> Result<(), DbError>;
}

#[derive(Debug, Clone)]
pub struct SqliteKnownPeersRepository {
    db: DatabaseConnection,
}

impl SqliteKnownPeersRepository {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }
}

#[async_trait]
impl KnownPeersRepository for SqliteKnownPeersRepository {
    async fn list(&self) -> Result<Vec<known_peer::Model>, DbError> {
        let peers = known_peer::Entity::find()
            .order_by_desc(known_peer::Column::PairedAt)
            .all(&self.db)
            .await?;
        Ok(peers)
    }

    async fn get(&self, node_id: &str) -> Result<Option<known_peer::Model>, DbError> {
        let peer = known_peer::Entity::find()
            .filter(known_peer::Column::NodeId.eq(node_id))
            .one(&self.db)
            .await?;
        Ok(peer)
    }

    async fn insert(&self, peer: known_peer::ActiveModel) -> Result<known_peer::Model, DbError> {
        let inserted = peer.insert(&self.db).await?;
        Ok(inserted)
    }

    async fn update_contact(
        &self,
        node_id: &str,
        last_seen_at: i64,
        last_known_addrs: &str,
        relay_url: Option<&str>,
    ) -> Result<(), DbError> {
        let peer = known_peer::ActiveModel {
            node_id: Set(node_id.to_string()),
            name: NotSet,
            platform: NotSet,
            last_known_addrs: Set(last_known_addrs.to_string()),
            relay_url: Set(relay_url.map(|value| value.to_string())),
            paired_at: NotSet,
            last_seen_at: Set(last_seen_at),
            // Contact refreshes never touch the remote delegation
            // permissions (#3659); they are owned by `update_permissions`.
            allow_remote_delegation: NotSet,
            max_execution_mode: NotSet,
            workspace_root: NotSet,
        };
        peer.update(&self.db).await?;
        Ok(())
    }

    async fn update_permissions(
        &self,
        node_id: &str,
        allow_remote_delegation: bool,
        max_execution_mode: &str,
        workspace_root: Option<&str>,
    ) -> Result<(), DbError> {
        let peer = known_peer::ActiveModel {
            node_id: Set(node_id.to_string()),
            name: NotSet,
            platform: NotSet,
            last_known_addrs: NotSet,
            relay_url: NotSet,
            paired_at: NotSet,
            last_seen_at: NotSet,
            allow_remote_delegation: Set(allow_remote_delegation),
            max_execution_mode: Set(max_execution_mode.to_string()),
            workspace_root: Set(workspace_root.map(|value| value.to_string())),
        };
        peer.update(&self.db).await?;
        Ok(())
    }

    async fn delete(&self, node_id: &str) -> Result<(), DbError> {
        known_peer::Entity::delete_by_id(node_id)
            .exec(&self.db)
            .await?;
        Ok(())
    }
}
