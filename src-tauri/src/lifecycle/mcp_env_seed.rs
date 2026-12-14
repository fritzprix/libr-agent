//! Seed external MCP servers from an environment variable.
//!
//! Mirrors `llm_env_seed.rs`: a clean DB boots with the servers CI and the demo
//! profile need. Explicit opt-in via env, so prod/dev are unaffected unless the
//! variable is set.
//!
//! Variables:
//! - `LIBRAGENT_MCP_SEED_JSON` — JSON array of
//!   `{ "name": <string>, "config": <MCPServerConfig JSON object>,
//!      "assistant": <optional assistant name> }`.
//!
//! Rows are created through `MCPServerRepository::create_with_verification`, the
//! app's own configuration path, with verification left pending so the app
//! verifies and discovers tools on first connect. A server with the same name
//! that already exists is left untouched, which keeps the seed idempotent.
//!
//! When `assistant` is set, the seeded server's id is appended to that
//! assistant's `config.mcpServerIds` (also idempotent). Call this after
//! default assistants exist so the name resolves.

use crate::repositories::assistant_repository::{AssistantRepository, SqliteAssistantRepository};
use crate::repositories::mcp_server_repository::{MCPServerRepository, SqliteMCPServerRepository};
use sea_orm::DatabaseConnection;
use serde_json::{json, Value};
use std::env;

pub const SEED_ENV: &str = "LIBRAGENT_MCP_SEED_JSON";

/// One entry of the seed document, before it touches the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedEntry {
    pub name: String,
    pub config: Value,
    /// When set, append the seeded server id to this assistant's `mcpServerIds`.
    pub assistant: Option<String>,
}

/// Parse and validate the seed document. Pure, so it can be unit-tested
/// without a database.
pub fn parse_seed_document(raw: &str) -> Result<Vec<SeedEntry>, String> {
    let value: Value = serde_json::from_str(raw).map_err(|e| format!("invalid JSON: {e}"))?;
    let items = value
        .as_array()
        .ok_or_else(|| "seed document must be a JSON array".to_string())?;
    let mut entries = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| format!("entry {index}: missing or empty \"name\""))?
            .to_string();
        let config = item
            .get("config")
            .filter(|config| config.is_object())
            .ok_or_else(|| format!("entry {index}: \"config\" must be a JSON object"))?
            .clone();
        let assistant = match item.get("assistant") {
            None => None,
            Some(Value::Null) => None,
            Some(value) => {
                let name = value
                    .as_str()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| {
                        format!("entry {index}: \"assistant\" must be a non-empty string")
                    })?;
                Some(name.to_string())
            }
        };
        entries.push(SeedEntry {
            name,
            config,
            assistant,
        });
    }
    Ok(entries)
}

/// Apply already-parsed seed entries to the database.
pub async fn seed_mcp_servers(db: &DatabaseConnection, entries: &[SeedEntry]) {
    let mcp_repo = SqliteMCPServerRepository::new(db.clone());
    let assistant_repo = SqliteAssistantRepository::new(db.clone());
    for entry in entries {
        let name = &entry.name;
        let server_id = match mcp_repo.get_by_name(name).await {
            Ok(Some(existing)) => {
                log::info!("MCP env seed: '{name}' already exists; left untouched");
                existing.id
            }
            Ok(None) => match mcp_repo
                .create_with_verification(name, entry.config.clone(), true)
                .await
            {
                Ok(created) => {
                    log::info!("✅ Seeded MCP server '{name}' from env");
                    created.id
                }
                Err(error) => {
                    log::error!("Failed to seed MCP server '{name}': {error}");
                    continue;
                }
            },
            Err(error) => {
                log::error!("Failed to look up MCP server '{name}': {error}");
                continue;
            }
        };

        if let Some(assistant_name) = entry.assistant.as_deref() {
            if let Err(error) =
                bind_server_to_assistant(&assistant_repo, assistant_name, &server_id).await
            {
                log::error!(
                    "Failed to bind MCP server '{name}' to assistant '{assistant_name}': {error}"
                );
            }
        }
    }
}

/// Create the seeded servers when `LIBRAGENT_MCP_SEED_JSON` is set.
pub async fn seed_mcp_servers_from_env(db: &DatabaseConnection) {
    let raw = match env::var(SEED_ENV) {
        Ok(value) if !value.trim().is_empty() => value,
        _ => return,
    };
    let entries = match parse_seed_document(&raw) {
        Ok(entries) => entries,
        Err(error) => {
            log::warn!("{SEED_ENV} ignored: {error}");
            return;
        }
    };
    seed_mcp_servers(db, &entries).await;
}

async fn bind_server_to_assistant(
    repo: &SqliteAssistantRepository,
    assistant_name: &str,
    server_id: &str,
) -> Result<(), String> {
    let assistants = repo
        .list_assistants()
        .await
        .map_err(|e| format!("list assistants: {e}"))?;
    let Some(assistant) = assistants
        .into_iter()
        .find(|assistant| assistant.name == assistant_name)
    else {
        log::warn!("MCP env seed: assistant '{assistant_name}' not found; server left unbound");
        return Ok(());
    };

    let mut config: Value = serde_json::from_str(&assistant.config).unwrap_or_else(|_| json!({}));
    if !config.is_object() {
        config = json!({});
    }
    let ids = config
        .as_object_mut()
        .expect("config object")
        .entry("mcpServerIds")
        .or_insert_with(|| json!([]));
    if !ids.is_array() {
        *ids = json!([]);
    }
    let already_bound = ids
        .as_array()
        .map(|arr| arr.iter().any(|value| value.as_str() == Some(server_id)))
        .unwrap_or(false);
    if already_bound {
        log::info!(
            "MCP env seed: assistant '{assistant_name}' already lists server {server_id}; left untouched"
        );
        return Ok(());
    }
    ids.as_array_mut()
        .expect("mcpServerIds array")
        .push(Value::String(server_id.to_string()));

    repo.update_assistant(&assistant.id, None, Some(config.to_string()))
        .await
        .map_err(|e| format!("update assistant: {e}"))?;
    log::info!("✅ Bound MCP server {server_id} to assistant '{assistant_name}'");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{assistant, mcp_server};
    use sea_orm::{ConnectionTrait, Database, Schema};
    use serde_json::json;

    async fn setup_db() -> DatabaseConnection {
        let db = Database::connect("sqlite::memory:")
            .await
            .expect("connect memory db");
        let schema = Schema::new(db.get_database_backend());
        for stmt in [
            schema.create_table_from_entity(assistant::Entity),
            schema.create_table_from_entity(mcp_server::Entity),
        ] {
            db.execute(db.get_database_backend().build(&stmt))
                .await
                .expect("create table");
        }
        db
    }

    #[test]
    fn parses_a_valid_seed_document() {
        let raw = json!([
            {
                "name": "mock-tools",
                "config": { "transport": { "type": "stdio", "command": "node" } },
                "assistant": "App Wizard"
            }
        ])
        .to_string();
        let entries = parse_seed_document(&raw).expect("valid document");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "mock-tools");
        assert_eq!(entries[0].config["transport"]["command"], "node");
        assert_eq!(entries[0].assistant.as_deref(), Some("App Wizard"));
    }

    #[test]
    fn rejects_a_non_array_or_malformed_document() {
        assert!(parse_seed_document("not json").is_err());
        assert!(parse_seed_document("{}").is_err());
    }

    #[test]
    fn rejects_an_entry_without_a_name_or_object_config() {
        assert!(parse_seed_document("[{}]").is_err());
        assert!(parse_seed_document("[{\"name\":\"x\"}]").is_err());
        assert!(parse_seed_document("[{\"name\":\"x\",\"config\":[]}]").is_err());
        assert!(parse_seed_document("[{\"name\":\"  \",\"config\":{}}]").is_err());
        assert!(
            parse_seed_document("[{\"name\":\"x\",\"config\":{},\"assistant\": \"  \"}]").is_err()
        );
    }

    #[test]
    fn trims_names_and_keeps_document_order() {
        let raw = json!([
            { "name": " b ", "config": {} },
            { "name": "a", "config": {}, "assistant": " Libr Assistant " }
        ])
        .to_string();
        let entries = parse_seed_document(&raw).expect("valid document");
        assert_eq!(entries[0].name, "b");
        assert_eq!(entries[1].name, "a");
        assert_eq!(entries[1].assistant.as_deref(), Some("Libr Assistant"));
    }

    #[tokio::test]
    async fn seed_creates_server_binds_assistant_and_is_idempotent() {
        let db = setup_db().await;
        let assistants = SqliteAssistantRepository::new(db.clone());
        assistants
            .create_assistant(
                "asst-1".to_string(),
                "App Wizard".to_string(),
                json!({ "mcpServerIds": [] }).to_string(),
            )
            .await
            .expect("create assistant");

        let entries = vec![SeedEntry {
            name: "ci-mock-mcp".to_string(),
            config: json!({ "transport": { "type": "stdio", "command": "node" } }),
            assistant: Some("App Wizard".to_string()),
        }];
        seed_mcp_servers(&db, &entries).await;

        let mcp = SqliteMCPServerRepository::new(db.clone());
        let first = mcp
            .get_by_name("ci-mock-mcp")
            .await
            .expect("lookup")
            .expect("created");
        assert_eq!(first.verification_status.as_deref(), Some("pending"));

        let assistant = assistants
            .get_assistant("asst-1")
            .await
            .expect("get")
            .expect("exists");
        let config: Value = serde_json::from_str(&assistant.config).expect("json");
        assert_eq!(
            config["mcpServerIds"],
            json!([first.id]),
            "first seed binds the server id"
        );

        // Second call leaves the server row and the binding untouched.
        seed_mcp_servers(&db, &entries).await;
        let second = mcp
            .get_by_name("ci-mock-mcp")
            .await
            .expect("lookup")
            .expect("still there");
        assert_eq!(second.id, first.id);
        let assistant = assistants
            .get_assistant("asst-1")
            .await
            .expect("get")
            .expect("exists");
        let config: Value = serde_json::from_str(&assistant.config).expect("json");
        assert_eq!(config["mcpServerIds"], json!([first.id]));
    }

    #[tokio::test]
    async fn seed_from_env_ignores_malformed_document() {
        let db = setup_db().await;
        let assistants = SqliteAssistantRepository::new(db.clone());
        assistants
            .create_assistant(
                "asst-1".to_string(),
                "App Wizard".to_string(),
                "{}".to_string(),
            )
            .await
            .expect("create assistant");

        // SAFETY: test-only, single-threaded for this env key within the test.
        unsafe {
            env::set_var(SEED_ENV, "not-json");
        }
        seed_mcp_servers_from_env(&db).await;
        unsafe {
            env::remove_var(SEED_ENV);
        }

        let mcp = SqliteMCPServerRepository::new(db.clone());
        assert!(mcp.list().await.expect("list").is_empty());
    }
}
