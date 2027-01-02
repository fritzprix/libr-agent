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
        // Without keys, an entry whose only value was an `apiKey` has nothing
        // to import (the field never arrives), so it is not listed and no
        // empty `{}` provider entry is written.
        if !include_api_keys
            && peer_entry.as_object().is_some_and(|map| {
                !map.iter()
                    .any(|(field, value)| field != "apiKey" && !value.is_null())
            })
        {
            continue;
        }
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

/// The entry to import: the adjusted peer entry replaces the local entry
/// wholesale, so an overwrite never leaves stale local fields behind. Without
/// keys only the local `apiKey` is carried over — the adjusted peer entry has
/// none.
pub(crate) fn merge_entry(local_base: &Value, peer_entry: &Value, include_api_keys: bool) -> Value {
    let mut merged = adjusted_entry(peer_entry, include_api_keys);
    if !include_api_keys {
        if let (Some(map), Some(api_key)) = (
            merged.as_object_mut(),
            local_base.get("apiKey").filter(|value| !value.is_null()),
        ) {
            map.insert("apiKey".to_string(), api_key.clone());
        }
    }
    merged
}
