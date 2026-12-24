//! Model and provider settings import from a paired device (#3662).
//!
//! Right after two devices pair, the user may import the peer's model and
//! provider settings. The five keys are `serviceConfigs`, `customProviders`,
//! `preferredModel`, `fallbackModel`, and `complexityModelMapping`.
//!
//! Layout:
//! - [`collect_model_settings`]: the sending side — answers a peer's
//!   `get_model_settings` request with the five keys, removing every `apiKey`
//!   field when the caller did not ask for keys. The answer body is never
//!   logged.
//! - [`compare_model_settings`]: classifies each entry as missing, conflicting,
//!   or unchanged against the local settings.
//! - [`preview_peer_model_settings`] / [`apply_peer_model_settings`]: the
//!   dialog flow — preview writes nothing; apply adds every missing entry and
//!   changes a conflict only when the user chose `overwrite`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::p2p::remote_session::client::RemoteSessionClient;
use crate::repositories::SettingsRepository;

/// The five settings keys this feature imports and exports (#3662).
pub const MODEL_SETTINGS_KEYS: [&str; 5] = [
    "serviceConfigs",
    "customProviders",
    "preferredModel",
    "fallbackModel",
    "complexityModelMapping",
];

/// Complexity mapping levels, in mapping order.
const COMPLEXITY_LEVELS: [&str; 3] = ["low", "normal", "high"];

/// One importable settings entry: a builtin provider, a custom provider id,
/// or one model key (or its complexity level). `label` is display data (a
/// provider name or key) and never a secret — previews never return API key
/// values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportEntry {
    /// Entry category: `serviceConfig`, `customProvider`, `preferredModel`,
    /// `fallbackModel`, or `complexityModelMapping`.
    pub kind: String,
    /// Provider key, custom provider id, or complexity level; empty for the
    /// plain model keys.
    pub key: String,
    /// Provider name or key for display; empty for the plain model keys.
    pub label: String,
}

impl ImportEntry {
    /// Stable id the frontend uses to answer a conflict choice.
    pub fn id(&self) -> String {
        if self.key.is_empty() {
            self.kind.clone()
        } else {
            format!("{}:{}", self.kind, self.key)
        }
    }
}

/// What an import would change, per entry. `missing` entries are added
/// without asking; `conflicts` entries need a per-entry choice.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSettingsPreview {
    pub missing: Vec<ImportEntry>,
    pub conflicts: Vec<ImportEntry>,
}

/// The user's choice for one conflict entry (#3662).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConflictChoice {
    Overwrite,
    Keep,
}

/// What an apply run changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplySummary {
    pub added: usize,
    pub overwritten: usize,
    pub kept: usize,
}

/// Parses the command's `choices` map (`entry id` -> `overwrite`/`keep`),
/// rejecting unknown values instead of silently defaulting them.
pub fn parse_conflict_choices(
    choices: &HashMap<String, String>,
) -> Result<HashMap<String, ConflictChoice>, String> {
    let mut parsed = HashMap::with_capacity(choices.len());
    for (entry_id, choice) in choices {
        let value = match choice.as_str() {
            "overwrite" => ConflictChoice::Overwrite,
            "keep" => ConflictChoice::Keep,
            other => {
                return Err(format!(
                    "Unknown conflict choice '{other}' for entry '{entry_id}' (expected 'overwrite' or 'keep')"
                ))
            }
        };
        parsed.insert(entry_id.clone(), value);
    }
    Ok(parsed)
}

/// Collects the five settings keys for a peer answer (#3662 item 1).
/// `include_api_keys = false` removes every `apiKey` field from the
/// `serviceConfigs` and `customProviders` entries. A stored row that is not
/// valid JSON fails the answer loudly; the body is never logged.
pub async fn collect_model_settings(
    settings: &dyn SettingsRepository,
    include_api_keys: bool,
) -> Result<Value, String> {
    let mut body = Map::new();
    for key in MODEL_SETTINGS_KEYS {
        let stored = settings
            .get(key)
            .await
            .map_err(|e| format!("Failed to read setting {key}: {e}"))?;
        let value = match stored {
            Some(model) => serde_json::from_str::<Value>(&model.value)
                .map_err(|e| format!("Setting {key} is not valid JSON: {e}"))?,
            None => Value::Null,
        };
        body.insert((*key).to_string(), value);
    }
    let mut body = Value::Object(body);
    if !include_api_keys {
        strip_api_keys(&mut body);
    }
    Ok(body)
}

/// Removes the `apiKey` field from every `serviceConfigs` entry and every
/// `customProviders` entry, in place.
pub fn strip_api_keys(body: &mut Value) {
    let Some(map) = body.as_object_mut() else {
        return;
    };
    if let Some(configs) = map.get_mut("serviceConfigs").and_then(Value::as_object_mut) {
        for entry in configs.values_mut() {
            if let Some(entry) = entry.as_object_mut() {
                entry.remove("apiKey");
            }
        }
    }
    if let Some(providers) = map.get_mut("customProviders").and_then(Value::as_array_mut) {
        for entry in providers.iter_mut() {
            if let Some(entry) = entry.as_object_mut() {
                entry.remove("apiKey");
            }
        }
    }
}

/// Reads the local values of the five keys; a missing row reads as JSON
/// `null`, an invalid stored value fails loudly.
pub async fn read_local_model_settings(settings: &dyn SettingsRepository) -> Result<Value, String> {
    let mut local = Map::new();
    for key in MODEL_SETTINGS_KEYS {
        let stored = settings
            .get(key)
            .await
            .map_err(|e| format!("Failed to read local setting {key}: {e}"))?;
        let value = match stored {
            Some(model) => serde_json::from_str::<Value>(&model.value)
                .map_err(|e| format!("Local setting {key} is not valid JSON: {e}"))?,
            None => Value::Null,
        };
        local.insert((*key).to_string(), value);
    }
    Ok(Value::Object(local))
}

/// Classifies the peer's five keys against the local settings (#3662 item 2):
/// an entry the local device has no value for is `missing`, an existing but
/// different entry is a `conflict`, an equal entry is unchanged (not
/// returned). With `include_api_keys = false` the `apiKey` field takes no
/// part in the comparison — no key values were sent, and a local key must not
/// turn every entry into a conflict.
pub fn compare_model_settings(
    local: &Value,
    peer: &Value,
    include_api_keys: bool,
) -> ModelSettingsPreview {
    let mut preview = ModelSettingsPreview::default();

    // serviceConfigs: per provider. A provider without a local `apiKey` and
    // `baseUrl` has no local value; any other local entry participates.
    for (provider, peer_entry) in object_pairs(peer, "serviceConfigs") {
        let local_entry = object_map(local, "serviceConfigs").and_then(|map| {
            map.get(provider.as_str())
                .filter(|value| value.is_object())
                .cloned()
        });
        match &local_entry {
            Some(entry) if entry_has_local_value(entry) => {
                if !entries_equal(entry, peer_entry, include_api_keys) {
                    preview.conflicts.push(ImportEntry {
                        kind: "serviceConfig".to_string(),
                        key: provider.clone(),
                        label: provider.clone(),
                    });
                }
            }
            _ => preview.missing.push(ImportEntry {
                kind: "serviceConfig".to_string(),
                key: provider.clone(),
                label: provider.clone(),
            }),
        }
    }

    // customProviders: per id. An id that is not local is missing.
    if let Some(peer_providers) = peer.get("customProviders").and_then(Value::as_array) {
        let local_providers = local
            .get("customProviders")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for peer_provider in peer_providers {
            let Some(peer_id) = peer_provider.get("id").and_then(Value::as_str) else {
                continue;
            };
            let label = peer_provider
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(peer_id)
                .to_string();
            match local_providers
                .iter()
                .find(|entry| entry.get("id").and_then(Value::as_str) == Some(peer_id))
            {
                Some(local_provider) if local_provider.is_object() => {
                    if !entries_equal(local_provider, peer_provider, include_api_keys) {
                        preview.conflicts.push(ImportEntry {
                            kind: "customProvider".to_string(),
                            key: peer_id.to_string(),
                            label: label.clone(),
                        });
                    }
                }
                _ => preview.missing.push(ImportEntry {
                    kind: "customProvider".to_string(),
                    key: peer_id.to_string(),
                    label,
                }),
            }
        }
    }

    // preferredModel / fallbackModel: unset locally means missing.
    for key in ["preferredModel", "fallbackModel"] {
        let peer_value = peer.get(key).unwrap_or(&Value::Null);
        if peer_value.is_null() {
            continue;
        }
        let local_value = local.get(key).unwrap_or(&Value::Null);
        if local_value.is_null() {
            preview.missing.push(ImportEntry {
                kind: (*key).to_string(),
                key: String::new(),
                label: String::new(),
            });
        } else if local_value != peer_value {
            preview.conflicts.push(ImportEntry {
                kind: (*key).to_string(),
                key: String::new(),
                label: String::new(),
            });
        }
    }

    // complexityModelMapping: per level.
    for level in COMPLEXITY_LEVELS {
        let peer_value = object_map(peer, "complexityModelMapping")
            .and_then(|map| map.get(level))
            .unwrap_or(&Value::Null);
        if peer_value.is_null() {
            continue;
        }
        let local_value = object_map(local, "complexityModelMapping")
            .and_then(|map| map.get(level))
            .unwrap_or(&Value::Null);
        if local_value.is_null() {
            preview.missing.push(ImportEntry {
                kind: "complexityModelMapping".to_string(),
                key: (*level).to_string(),
                label: String::new(),
            });
        } else if local_value != peer_value {
            preview.conflicts.push(ImportEntry {
                kind: "complexityModelMapping".to_string(),
                key: (*level).to_string(),
                label: String::new(),
            });
        }
    }

    preview
}

/// True when the local provider entry carries a value worth keeping: an
/// `apiKey` or a `baseUrl` (#3662 item 2's missing rule).
fn entry_has_local_value(entry: &Value) -> bool {
    ["apiKey", "baseUrl"].iter().any(|field| {
        entry
            .get(*field)
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
    })
}

/// Deep equality of two provider entries, ignoring `apiKey` when the import
/// does not carry keys.
fn entries_equal(local: &Value, peer: &Value, include_api_keys: bool) -> bool {
    if include_api_keys {
        return local == peer;
    }
    let mut local_view = local.clone();
    let mut peer_view = peer.clone();
    if let Some(local_map) = local_view.as_object_mut() {
        local_map.remove("apiKey");
    }
    if let Some(peer_map) = peer_view.as_object_mut() {
        peer_map.remove("apiKey");
    }
    local_view == peer_view
}

/// The peer's object under `key`, when present.
fn object_map<'a>(value: &'a Value, key: &str) -> Option<&'a Map<String, Value>> {
    value.get(key).and_then(Value::as_object)
}

/// Iterates the object pairs under `key` (empty when absent or not an object).
fn object_pairs<'a>(value: &'a Value, key: &str) -> Vec<(String, &'a Value)> {
    object_map(value, key)
        .map(|map| {
            map.iter()
                .filter(|(_, entry)| entry.is_object())
                .map(|(name, entry)| (name.clone(), entry))
                .collect()
        })
        .unwrap_or_default()
}

/// Fetches the peer's settings and classifies them against the local ones.
/// Writes nothing (#3662 item 2).
pub async fn preview_peer_model_settings(
    client: &RemoteSessionClient,
    settings: &dyn SettingsRepository,
    node_id: &str,
    include_api_keys: bool,
) -> Result<ModelSettingsPreview, String> {
    let peer = client
        .get_model_settings(node_id, include_api_keys)
        .await
        .map_err(|e| e.to_string())?;
    let local = read_local_model_settings(settings).await?;
    Ok(compare_model_settings(&local, &peer, include_api_keys))
}

/// Adds every missing entry and applies the user's choice per conflict
/// (#3662 item 2). A conflict without an `overwrite` choice keeps the local
/// value. With `include_api_keys = false` the local `apiKey` values survive
/// every write. Only changed keys are stored, in one `set_many`.
pub async fn apply_peer_model_settings(
    client: &RemoteSessionClient,
    settings: &dyn SettingsRepository,
    node_id: &str,
    include_api_keys: bool,
    choices: &HashMap<String, ConflictChoice>,
) -> Result<ApplySummary, String> {
    // Get the peer settings again: the dialog may have stayed open while the
    // peer or the local device changed.
    let peer = client
        .get_model_settings(node_id, include_api_keys)
        .await
        .map_err(|e| e.to_string())?;
    let local = read_local_model_settings(settings).await?;
    let preview = compare_model_settings(&local, &peer, include_api_keys);

    let mut changes: HashMap<String, Value> = HashMap::new();
    let mut summary = ApplySummary {
        added: 0,
        overwritten: 0,
        kept: 0,
    };

    // serviceConfigs: merge missing providers in; overwrite replaces a
    // conflicting provider's entry.
    let mut service_configs = object_map(&local, "serviceConfigs")
        .cloned()
        .unwrap_or_default();
    let mut configs_changed = false;
    for entry in &preview.missing {
        if entry.kind != "serviceConfig" {
            continue;
        }
        let peer_entry = peer
            .get("serviceConfigs")
            .and_then(|configs| configs.get(&entry.key))
            .cloned()
            .unwrap_or(Value::Null);
        if peer_entry.is_null() {
            continue;
        }
        let base = service_configs
            .get(&entry.key)
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        service_configs.insert(
            entry.key.clone(),
            merge_entry(&base, &peer_entry, include_api_keys),
        );
        configs_changed = true;
        summary.added += 1;
    }
    for entry in &preview.conflicts {
        if entry.kind != "serviceConfig" {
            continue;
        }
        if choices.get(&entry.id()) == Some(&ConflictChoice::Overwrite) {
            let peer_entry = peer
                .get("serviceConfigs")
                .and_then(|configs| configs.get(&entry.key))
                .cloned()
                .unwrap_or(Value::Null);
            if peer_entry.is_null() {
                continue;
            }
            let base = service_configs
                .get(&entry.key)
                .cloned()
                .unwrap_or_else(|| Value::Object(Map::new()));
            service_configs.insert(
                entry.key.clone(),
                merge_entry(&base, &peer_entry, include_api_keys),
            );
            configs_changed = true;
            summary.overwritten += 1;
        } else {
            summary.kept += 1;
        }
    }
    if configs_changed {
        changes.insert("serviceConfigs".to_string(), Value::Object(service_configs));
    }

    // customProviders: append missing providers by id; overwrite replaces the
    // conflicting entry in place.
    let mut custom_providers = local
        .get("customProviders")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut providers_changed = false;
    if let Some(peer_providers) = peer.get("customProviders").and_then(Value::as_array) {
        for peer_provider in peer_providers {
            let Some(peer_id) = peer_provider.get("id").and_then(Value::as_str) else {
                continue;
            };
            let local_index = custom_providers
                .iter()
                .position(|entry| entry.get("id").and_then(Value::as_str) == Some(peer_id));
            let missing = preview
                .missing
                .iter()
                .any(|entry| entry.kind == "customProvider" && entry.key == peer_id);
            let conflict_id = format!("customProvider:{peer_id}");
            let overwrite = preview.conflicts.iter().any(|entry| {
                entry.kind == "customProvider"
                    && entry.key == peer_id
                    && choices.get(&conflict_id) == Some(&ConflictChoice::Overwrite)
            });
            if missing {
                custom_providers.push(adjusted_entry(peer_provider, include_api_keys));
                providers_changed = true;
                summary.added += 1;
            } else if overwrite {
                if let Some(index) = local_index {
                    let base = custom_providers[index].clone();
                    custom_providers[index] = merge_entry(&base, peer_provider, include_api_keys);
                    providers_changed = true;
                    summary.overwritten += 1;
                }
            } else if preview
                .conflicts
                .iter()
                .any(|entry| entry.kind == "customProvider" && entry.key == peer_id)
            {
                summary.kept += 1;
            }
        }
    }
    if providers_changed {
        changes.insert(
            "customProviders".to_string(),
            Value::Array(custom_providers),
        );
    }

    // preferredModel / fallbackModel / complexityModelMapping levels.
    for key in ["preferredModel", "fallbackModel"] {
        let entry_kind = key;
        let missing = preview.missing.iter().any(|entry| entry.kind == entry_kind);
        let overwritten = preview.conflicts.iter().any(|entry| {
            entry.kind == entry_kind && choices.get(&entry.id()) == Some(&ConflictChoice::Overwrite)
        });
        let conflict = preview
            .conflicts
            .iter()
            .any(|entry| entry.kind == entry_kind);
        if missing || overwritten {
            if let Some(peer_value) = peer.get(key) {
                if !peer_value.is_null() {
                    changes.insert(key.to_string(), peer_value.clone());
                    if missing {
                        summary.added += 1;
                    } else {
                        summary.overwritten += 1;
                    }
                }
            }
        } else if conflict {
            summary.kept += 1;
        }
    }
    let mut complexity = object_map(&local, "complexityModelMapping")
        .cloned()
        .unwrap_or_default();
    let mut complexity_changed = false;
    for level in COMPLEXITY_LEVELS {
        let entry_id = format!("complexityModelMapping:{level}");
        let peer_value = object_map(&peer, "complexityModelMapping")
            .and_then(|map| map.get(level))
            .cloned()
            .unwrap_or(Value::Null);
        if peer_value.is_null() {
            continue;
        }
        let missing = preview
            .missing
            .iter()
            .any(|entry| entry.kind == "complexityModelMapping" && entry.key == level);
        let overwrite = preview.conflicts.iter().any(|entry| {
            entry.kind == "complexityModelMapping"
                && entry.key == level
                && choices.get(&entry_id) == Some(&ConflictChoice::Overwrite)
        });
        let conflict = preview
            .conflicts
            .iter()
            .any(|entry| entry.kind == "complexityModelMapping" && entry.key == level);
        if missing || overwrite {
            complexity.insert(level.to_string(), peer_value);
            complexity_changed = true;
            if missing {
                summary.added += 1;
            } else {
                summary.overwritten += 1;
            }
        } else if conflict {
            summary.kept += 1;
        }
    }
    if complexity_changed {
        changes.insert(
            "complexityModelMapping".to_string(),
            Value::Object(complexity),
        );
    }

    if !changes.is_empty() {
        settings
            .set_many(changes)
            .await
            .map_err(|e| format!("Failed to store the imported settings: {e}"))?;
    }
    Ok(summary)
}

/// The peer entry adjusted for the import: without an `apiKey` field when the
/// import does not carry keys.
fn adjusted_entry(peer_entry: &Value, include_api_keys: bool) -> Value {
    if include_api_keys {
        return peer_entry.clone();
    }
    let mut adjusted = peer_entry.clone();
    if let Some(map) = adjusted.as_object_mut() {
        map.remove("apiKey");
    }
    adjusted
}

/// Merges the peer entry over the local base. Without keys the local `apiKey`
/// survives: the adjusted peer entry has none, so the base value stays.
fn merge_entry(local_base: &Value, peer_entry: &Value, include_api_keys: bool) -> Value {
    let peer_adjusted = adjusted_entry(peer_entry, include_api_keys);
    let (Some(base_map), Some(peer_map)) = (
        local_base.as_object().cloned(),
        peer_adjusted.as_object().cloned(),
    ) else {
        return peer_adjusted;
    };
    let mut merged = base_map;
    for (field, value) in peer_map {
        merged.insert(field, value);
    }
    Value::Object(merged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::p2p::remote_session::client::{PeerTransport, RemoteCallError, RemoteSessionClient};
    use crate::p2p::remote_session::protocol::{
        refusal, RemoteRequest, RemoteResponse, ResponseStatus,
    };
    use crate::p2p::remote_session::testing::{insert_peer, migrated_db, test_context};
    use crate::repositories::{SettingsRepository, SqliteSettingsRepository};
    use async_trait::async_trait;
    use serde_json::json;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    // ── Helpers ───────────────────────────────────────────────────────────

    async fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "libragent_model_settings_test_{tag}_{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cleanup(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Returns a canned peer answer for every `get_model_settings` request,
    /// stripping the keys exactly like the real receiver does when the caller
    /// did not ask for them.
    struct StubTransport {
        answer: Value,
    }

    #[async_trait]
    impl PeerTransport for StubTransport {
        async fn call(
            &self,
            _peer: &str,
            request: &RemoteRequest,
        ) -> Result<RemoteResponse, RemoteCallError> {
            match request {
                RemoteRequest::GetModelSettings { include_api_keys } => {
                    let mut answer = self.answer.clone();
                    if !include_api_keys {
                        strip_api_keys(&mut answer);
                    }
                    Ok(RemoteResponse::ok(answer))
                }
                other => panic!("unexpected request: {other:?}"),
            }
        }
    }

    fn stub_client(answer: Value) -> RemoteSessionClient {
        RemoteSessionClient::new(Arc::new(StubTransport { answer }))
    }

    fn peer_settings() -> Value {
        json!({
            "serviceConfigs": {
                "openai": { "apiKey": "sk-peer-openai", "baseUrl": "https://api.peer/v1" },
                "anthropic": { "apiKey": "sk-peer-anthropic" },
                "deepseek": { "apiKey": "sk-peer-deepseek", "baseUrl": "https://api.deep/v1" }
            },
            "customProviders": [
                { "id": "c1", "name": "Local LLM", "baseUrl": "http://10.0.0.2:8000/v1", "apiKey": "sk-peer-c1" }
            ],
            "preferredModel": { "provider": "openai", "model": "gpt-peer" },
            "fallbackModel": null,
            "complexityModelMapping": { "low": { "provider": "openai", "model": "gpt-peer-low" } }
        })
    }

    /// Local device state for the compare/apply tests: `openai` and
    /// `preferredModel` conflict, `anthropic` is unchanged, `deepseek` and
    /// the custom provider are missing locally.
    fn local_settings() -> Value {
        json!({
            "serviceConfigs": {
                "openai": { "apiKey": "sk-local-openai", "baseUrl": "https://api.local/v1" },
                "anthropic": { "apiKey": "sk-peer-anthropic" }
            },
            "customProviders": [
                { "id": "c-local", "name": "Other", "baseUrl": "http://other/v1" }
            ],
            "preferredModel": { "provider": "openai", "model": "gpt-local" },
            "fallbackModel": { "provider": "openai", "model": "gpt-local-fb" },
            "complexityModelMapping": {}
        })
    }

    fn sorted_ids(entries: &[ImportEntry]) -> Vec<String> {
        let mut ids: Vec<String> = entries.iter().map(ImportEntry::id).collect();
        ids.sort();
        ids
    }

    async fn stored_json(settings: &SqliteSettingsRepository, key: &str) -> Value {
        match settings.get(key).await.unwrap() {
            Some(model) => serde_json::from_str(&model.value).unwrap(),
            None => Value::Null,
        }
    }

    // ── Item 1: the sending side ──────────────────────────────────────────

    #[test]
    fn strip_api_keys_removes_every_key_field() {
        let mut body = peer_settings();
        strip_api_keys(&mut body);
        let text = body.to_string();
        assert!(!text.contains("apiKey"), "no apiKey may remain: {text}");
        assert!(!text.contains("sk-"), "no key value may remain: {text}");
        // The rest of the entries survive.
        assert_eq!(
            body["serviceConfigs"]["openai"]["baseUrl"],
            json!("https://api.peer/v1")
        );
        assert_eq!(body["customProviders"][0]["name"], json!("Local LLM"));
    }

    #[tokio::test]
    async fn model_settings_answer_gates_on_pairing_only() {
        let dir = temp_dir("gate").await;
        let db = migrated_db(&dir, "recv").await;
        let (ctx, _backend) = test_context(&db).await;

        // An unpaired node id is refused.
        let response = ctx
            .handle_request(
                &RemoteRequest::GetModelSettings {
                    include_api_keys: true,
                },
                "peer-x",
            )
            .await;
        assert_eq!(response.status, ResponseStatus::Refused);
        assert_eq!(
            response.error_code().as_deref(),
            Some(refusal::PEER_NOT_PAIRED)
        );

        // Paired but delegation off: the settings read still works — pairing
        // is its only gate — while session operations stay refused.
        insert_peer(&db, "peer-b", false, "normal", None).await;
        let response = ctx
            .handle_request(
                &RemoteRequest::GetModelSettings {
                    include_api_keys: true,
                },
                "peer-b",
            )
            .await;
        assert_eq!(response.status, ResponseStatus::Ok);
        for key in MODEL_SETTINGS_KEYS {
            assert!(
                response.body.get(key).is_some(),
                "the answer must carry {key}"
            );
        }

        let response = ctx
            .handle_request(
                &RemoteRequest::GetSession {
                    session_id: "x".into(),
                },
                "peer-b",
            )
            .await;
        assert_eq!(
            response.error_code().as_deref(),
            Some(refusal::DELEGATION_DISABLED)
        );
        cleanup(&dir);
    }

    #[tokio::test]
    async fn answer_removes_api_keys_when_not_included() {
        let dir = temp_dir("keys").await;
        let db = migrated_db(&dir, "keys").await;
        let (ctx, _backend) = test_context(&db).await;
        insert_peer(&db, "peer-b", true, "normal", None).await;
        let settings = SqliteSettingsRepository::new(db.clone());
        settings
            .set(
                "serviceConfigs",
                json!({ "openai": { "apiKey": "sk-secret", "baseUrl": "https://api/v1" } }),
            )
            .await
            .unwrap();
        settings
            .set(
                "customProviders",
                json!([
                    { "id": "c1", "name": "L", "baseUrl": "http://x/v1", "apiKey": "sk-secret-2" }
                ]),
            )
            .await
            .unwrap();

        let with = ctx
            .handle_request(
                &RemoteRequest::GetModelSettings {
                    include_api_keys: true,
                },
                "peer-b",
            )
            .await;
        assert_eq!(with.status, ResponseStatus::Ok);
        assert!(with.body.to_string().contains("sk-secret"));

        let without = ctx
            .handle_request(
                &RemoteRequest::GetModelSettings {
                    include_api_keys: false,
                },
                "peer-b",
            )
            .await;
        assert_eq!(without.status, ResponseStatus::Ok);
        let text = without.body.to_string();
        assert!(
            !text.contains("apiKey") && !text.contains("sk-secret"),
            "no key may leave the device: {text}"
        );
        assert!(
            !text.contains("REDACTED"),
            "the answer never carries a placeholder"
        );
        assert_eq!(
            without.body["serviceConfigs"]["openai"]["baseUrl"],
            json!("https://api/v1")
        );
        cleanup(&dir);
    }

    // ── Item 2: preview and apply ─────────────────────────────────────────

    #[test]
    fn conflict_choices_reject_unknown_values() {
        let mut choices = HashMap::new();
        choices.insert("serviceConfig:openai".to_string(), "overwrite".to_string());
        choices.insert("preferredModel".to_string(), "keep".to_string());
        let parsed = parse_conflict_choices(&choices).unwrap();
        assert_eq!(
            parsed.get("serviceConfig:openai"),
            Some(&ConflictChoice::Overwrite)
        );
        assert_eq!(parsed.get("preferredModel"), Some(&ConflictChoice::Keep));

        choices.insert("serviceConfig:openai".to_string(), "delete".to_string());
        assert!(parse_conflict_choices(&choices).is_err());
    }

    #[test]
    fn compare_marks_missing_conflict_and_unchanged() {
        let preview = compare_model_settings(&local_settings(), &peer_settings(), true);
        assert_eq!(
            sorted_ids(&preview.missing),
            vec![
                "complexityModelMapping:low".to_string(),
                "customProvider:c1".to_string(),
                "serviceConfig:deepseek".to_string(),
            ]
        );
        assert_eq!(
            sorted_ids(&preview.conflicts),
            vec![
                "preferredModel".to_string(),
                "serviceConfig:openai".to_string(),
            ]
        );
        // `anthropic` is equal and `fallbackModel` is unset on the peer:
        // neither is returned.
    }

    #[test]
    fn compare_ignores_api_key_when_keys_are_excluded() {
        let mut local = local_settings();
        // The local entry differs only by its API key.
        local["serviceConfigs"]["openai"] = json!({
            "apiKey": "sk-local-openai",
            "baseUrl": "https://api.peer/v1"
        });
        let preview = compare_model_settings(&local, &peer_settings(), false);
        assert!(
            !preview
                .conflicts
                .iter()
                .any(|entry| entry.kind == "serviceConfig" && entry.key == "openai"),
            "a local-only API key must not create a conflict: {:?}",
            preview.conflicts
        );
    }

    #[tokio::test]
    async fn preview_lists_every_peer_entry_when_local_is_empty() {
        let dir = temp_dir("preview").await;
        let db = migrated_db(&dir, "preview").await;
        let client = stub_client(peer_settings());
        let settings = SqliteSettingsRepository::new(db.clone());
        let preview = preview_peer_model_settings(&client, &settings, "peer-b", true)
            .await
            .unwrap();
        assert_eq!(
            sorted_ids(&preview.missing),
            vec![
                "complexityModelMapping:low".to_string(),
                "customProvider:c1".to_string(),
                "preferredModel".to_string(),
                "serviceConfig:anthropic".to_string(),
                "serviceConfig:deepseek".to_string(),
                "serviceConfig:openai".to_string(),
            ]
        );
        assert!(preview.conflicts.is_empty());
        cleanup(&dir);
    }

    #[tokio::test]
    async fn apply_adds_missing_and_overwrites_only_chosen() {
        let dir = temp_dir("apply").await;
        let db = migrated_db(&dir, "apply").await;
        let settings = SqliteSettingsRepository::new(db.clone());
        settings
            .set("serviceConfigs", local_settings()["serviceConfigs"].clone())
            .await
            .unwrap();
        settings
            .set("preferredModel", local_settings()["preferredModel"].clone())
            .await
            .unwrap();

        let client = stub_client(peer_settings());
        let mut choices = HashMap::new();
        // Only the openai conflict is overwritten; the preferredModel
        // conflict has no choice and must keep the local value.
        choices.insert(
            "serviceConfig:openai".to_string(),
            ConflictChoice::Overwrite,
        );

        let summary = apply_peer_model_settings(&client, &settings, "peer-b", true, &choices)
            .await
            .unwrap();
        assert_eq!(
            summary,
            ApplySummary {
                added: 3,
                overwritten: 1,
                kept: 1
            }
        );

        let configs = stored_json(&settings, "serviceConfigs").await;
        assert_eq!(
            configs["openai"],
            json!({ "apiKey": "sk-peer-openai", "baseUrl": "https://api.peer/v1" })
        );
        assert_eq!(configs["deepseek"]["baseUrl"], json!("https://api.deep/v1"));
        assert_eq!(
            configs["anthropic"],
            json!({ "apiKey": "sk-peer-anthropic" }),
            "an unchanged entry stays untouched"
        );
        assert_eq!(
            stored_json(&settings, "preferredModel").await,
            json!({ "provider": "openai", "model": "gpt-local" }),
            "a conflict without a choice keeps the local value"
        );
        assert_eq!(
            stored_json(&settings, "complexityModelMapping").await["low"],
            json!({ "provider": "openai", "model": "gpt-peer-low" })
        );
        let providers = stored_json(&settings, "customProviders").await;
        assert_eq!(providers.as_array().unwrap().len(), 1);
        assert_eq!(providers[0]["id"], json!("c1"));
        cleanup(&dir);
    }

    #[tokio::test]
    async fn apply_without_keys_keeps_local_api_key() {
        let dir = temp_dir("nokeys").await;
        let db = migrated_db(&dir, "nokeys").await;
        let settings = SqliteSettingsRepository::new(db.clone());
        settings
            .set(
                "serviceConfigs",
                json!({
                    "openai": { "apiKey": "sk-local-openai", "baseUrl": "https://api.local/v1" }
                }),
            )
            .await
            .unwrap();

        // The stub strips the keys from the answer, exactly like the real
        // receiver does when the caller did not ask for them.
        let client = stub_client(peer_settings());
        let mut choices = HashMap::new();
        choices.insert(
            "serviceConfig:openai".to_string(),
            ConflictChoice::Overwrite,
        );

        let summary = apply_peer_model_settings(&client, &settings, "peer-b", false, &choices)
            .await
            .unwrap();
        assert_eq!(
            summary,
            ApplySummary {
                added: 5,
                overwritten: 1,
                kept: 0
            }
        );

        let configs = stored_json(&settings, "serviceConfigs").await;
        // The overwritten entry keeps the local key; the peer's key never
        // arrives, and the added provider carries none.
        assert_eq!(
            configs["openai"],
            json!({ "apiKey": "sk-local-openai", "baseUrl": "https://api.peer/v1" })
        );
        assert_eq!(
            configs["deepseek"],
            json!({ "baseUrl": "https://api.deep/v1" })
        );
        assert!(
            !configs.to_string().contains("sk-peer"),
            "no peer key may be stored: {configs}"
        );
        cleanup(&dir);
    }
}
