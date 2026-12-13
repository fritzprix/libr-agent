//! Seed external MCP servers from an environment variable.
//!
//! Mirrors `llm_env_seed.rs`: a clean DB boots with the servers CI and the demo
//! profile need. Explicit opt-in via env, so prod/dev are unaffected unless the
//! variable is set.
//!
//! Variables:
//! - `LIBRAGENT_MCP_SEED_JSON` — JSON array of
//!   `{ "name": <string>, "config": <MCPServerConfig JSON object> }`.
//!
//! Rows are created through `MCPServerRepository::create_with_verification`, the
//! app's own configuration path, with verification left pending so the app
//! verifies and discovers tools on first connect. A server with the same name
//! that already exists is left untouched, which keeps the seed idempotent.

use crate::repositories::mcp_server_repository::{MCPServerRepository, SqliteMCPServerRepository};
use sea_orm::DatabaseConnection;
use serde_json::Value;
use std::env;

pub const SEED_ENV: &str = "LIBRAGENT_MCP_SEED_JSON";

/// One entry of the seed document, before it touches the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedEntry {
    pub name: String,
    pub config: Value,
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
        entries.push(SeedEntry { name, config });
    }
    Ok(entries)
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
    let repository = SqliteMCPServerRepository::new(db.clone());
    for entry in entries {
        let name = entry.name;
        match repository.get_by_name(&name).await {
            Ok(Some(_)) => {
                log::info!("MCP env seed: '{name}' already exists; left untouched");
            }
            Ok(None) => match repository
                .create_with_verification(&name, entry.config, true)
                .await
            {
                Ok(_) => log::info!("✅ Seeded MCP server '{name}' from env"),
                Err(error) => log::error!("Failed to seed MCP server '{name}': {error}"),
            },
            Err(error) => log::error!("Failed to look up MCP server '{name}': {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_a_valid_seed_document() {
        let raw = json!([
            {
                "name": "mock-tools",
                "config": { "transport": { "type": "stdio", "command": "node" } }
            }
        ])
        .to_string();
        let entries = parse_seed_document(&raw).expect("valid document");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "mock-tools");
        assert_eq!(entries[0].config["transport"]["command"], "node");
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
    }

    #[test]
    fn trims_names_and_keeps_document_order() {
        let raw = json!([
            { "name": " b ", "config": {} },
            { "name": "a", "config": {} }
        ])
        .to_string();
        let entries = parse_seed_document(&raw).expect("valid document");
        assert_eq!(entries[0].name, "b");
        assert_eq!(entries[1].name, "a");
    }
}
