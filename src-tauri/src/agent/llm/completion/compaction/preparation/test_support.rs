//! Test-support helpers shared by the preparation modules' test modules.

use crate::agent::state::AgentSession;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

pub(super) fn active_with(session: AgentSession) -> Arc<RwLock<HashMap<String, AgentSession>>> {
    let mut map = HashMap::new();
    map.insert(session.metadata.id.clone(), session);
    Arc::new(RwLock::new(map))
}

/// `get_settings_repository()` panics when unset; settings reads degrade to
/// defaults when the settings table is absent, so an empty temp-file DB is
/// enough. Serialized with the other global-state tests via the shared
/// mutex.
pub(super) async fn init_settings_repository_for_test() {
    static DB_DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    let dir = DB_DIR.get_or_init(|| {
        tempfile::Builder::new()
            .prefix("libragent_ladder_scope_test")
            .tempdir()
            .expect("failed to create test database directory")
    });
    let db_path = dir.path().join("settings.db");
    let mut options = sea_orm::ConnectOptions::new(format!(
        "sqlite://{}?mode=rwc",
        db_path.to_string_lossy().replace('\\', "/")
    ));
    options.max_connections(1);
    let db = sea_orm::Database::connect(options)
        .await
        .expect("failed to connect to test database");
    crate::state::set_settings_repository(crate::repositories::SqliteSettingsRepository::new(db));
}
