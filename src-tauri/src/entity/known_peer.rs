use sea_orm::entity::prelude::*;

/// One paired P2P device (#3658).
///
/// `last_known_addrs` is a JSON array of socket addresses stored as text
/// (the `sessions.docker_config_json` convention); callers own
/// (de)serialization. `paired_at` and `last_seen_at` are Unix milliseconds.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "known_peers")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub node_id: String,
    pub name: String,
    pub platform: String,
    pub last_known_addrs: String,
    pub relay_url: Option<String>,
    pub paired_at: i64,
    pub last_seen_at: i64,
    /// Master switch for the remote Session API (#3659): while false, every
    /// remote request from this peer is refused (default-deny).
    pub allow_remote_delegation: bool,
    /// Highest execution mode this peer may request remotely
    /// (`normal` | `yolo` | `unsafe`, ordered by `ExecutionMode::rank`).
    pub max_execution_mode: String,
    /// Optional absolute path limit (#3659): a remote `create_session` with a
    /// `workspace_path` outside this directory is refused. `None` = no limit.
    pub workspace_root: Option<String>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
