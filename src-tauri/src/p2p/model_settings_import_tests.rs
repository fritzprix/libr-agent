//! Tests for [`super::model_settings_import`] (#3662).
//!
//! Kept in a sibling file so the production module stays under the 1,000-line
//! limit (gatekeeper G1.3 on PR #3774).

use super::model_settings_import::{
    apply_peer_model_settings, compare_model_settings, merge_entry, parse_conflict_choices,
    preview_peer_model_settings, strip_api_keys, ApplySummary, ConflictChoice, ImportEntry,
    MODEL_SETTINGS_KEYS,
};
use crate::p2p::remote_session::client::{PeerTransport, RemoteCallError, RemoteSessionClient};
use crate::p2p::remote_session::protocol::{
    refusal, RemoteRequest, RemoteResponse, ResponseStatus,
};
use crate::p2p::remote_session::testing::{insert_peer, migrated_db, test_context};
use crate::repositories::{SettingsRepository, SqliteSettingsRepository};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::HashMap;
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
    insert_peer(&db, "peer-b", false, "normal", None, "linux").await;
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
    insert_peer(&db, "peer-b", true, "normal", None, "linux").await;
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

#[test]
fn without_keys_entries_carrying_only_api_key_are_not_listed() {
    // S1.2: an entry that only carried an `apiKey` becomes empty after
    // stripping — there is nothing to import, so it must not be listed
    // (which would otherwise write an empty `{}` provider entry). The peer
    // body may arrive stripped or unstripped; both are handled.
    let peer = json!({
        "serviceConfigs": {
            "openai": { "apiKey": "sk-peer-openai", "baseUrl": "https://api.peer/v1" },
            "anthropic": { "apiKey": "sk-peer-anthropic" },
            "gemini": {}
        }
    });
    let preview = compare_model_settings(&json!({}), &peer, false);
    assert_eq!(
        sorted_ids(&preview.missing),
        vec!["serviceConfig:openai".to_string()]
    );
    assert!(preview.conflicts.is_empty());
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
    // receiver does when the caller did not ask for them. The peer's
    // `anthropic` entry only carried an `apiKey`, so without keys there is
    // nothing to import for it and it is not listed at all.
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
            added: 4,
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

// ── G1.4: an overwrite replaces the whole entry ───────────────────────

#[test]
fn merge_entry_replaces_entry_keeping_only_local_api_key() {
    let local = json!({
        "apiKey": "sk-local",
        "baseUrl": "https://stale.local/v1",
        "note": "stale local field"
    });
    let peer = json!({ "apiKey": "sk-peer", "baseUrl": "https://peer/v1" });

    // With keys: the peer entry replaces the local entry entirely.
    assert_eq!(merge_entry(&local, &peer, true), peer);

    // Without keys: only the local `apiKey` survives; stale fields are gone.
    let stripped = json!({ "baseUrl": "https://peer/v1" });
    assert_eq!(
        merge_entry(&local, &stripped, false),
        json!({ "apiKey": "sk-local", "baseUrl": "https://peer/v1" })
    );

    // A local entry without `apiKey` contributes nothing.
    assert_eq!(merge_entry(&json!({}), &stripped, false), stripped);
}

#[tokio::test]
async fn overwrite_clears_stale_local_fields() {
    let dir = temp_dir("stale").await;
    let db = migrated_db(&dir, "stale").await;
    let settings = SqliteSettingsRepository::new(db.clone());
    settings
        .set(
            "serviceConfigs",
            json!({
                "openai": {
                    "apiKey": "sk-local-openai",
                    "baseUrl": "https://api.stale.local/v1",
                    "note": "stale local field"
                }
            }),
        )
        .await
        .unwrap();

    // The peer carries only `apiKey` and `baseUrl` for `openai` — no `note`.
    let mut peer = peer_settings();
    peer["serviceConfigs"] =
        json!({ "openai": { "apiKey": "sk-peer-openai", "baseUrl": "https://api.peer/v1" } });
    let client = stub_client(peer);
    let mut choices = HashMap::new();
    choices.insert(
        "serviceConfig:openai".to_string(),
        ConflictChoice::Overwrite,
    );

    // With keys: the stored entry is exactly the peer's entry — the stale
    // `note` is gone — and a follow-up preview no longer reports a conflict.
    let summary = apply_peer_model_settings(&client, &settings, "peer-b", true, &choices)
        .await
        .unwrap();
    assert_eq!(summary.overwritten, 1);
    let configs = stored_json(&settings, "serviceConfigs").await;
    assert_eq!(
        configs["openai"],
        json!({ "apiKey": "sk-peer-openai", "baseUrl": "https://api.peer/v1" }),
        "overwrite must replace the whole entry"
    );
    let preview = preview_peer_model_settings(&client, &settings, "peer-b", true)
        .await
        .unwrap();
    assert!(
        !preview
            .conflicts
            .iter()
            .any(|entry| entry.kind == "serviceConfig" && entry.key == "openai"),
        "stale fields would keep the conflict alive: {:?}",
        preview.conflicts
    );
    cleanup(&dir);
}

#[tokio::test]
async fn overwrite_without_keys_clears_stale_fields_but_keeps_api_key() {
    let dir = temp_dir("stale-nokeys").await;
    let db = migrated_db(&dir, "stale-nokeys").await;
    let settings = SqliteSettingsRepository::new(db.clone());
    settings
        .set(
            "serviceConfigs",
            json!({
                "openai": {
                    "apiKey": "sk-local-openai",
                    "baseUrl": "https://api.stale.local/v1",
                    "note": "stale local field"
                }
            }),
        )
        .await
        .unwrap();

    let mut peer = peer_settings();
    peer["serviceConfigs"] =
        json!({ "openai": { "apiKey": "sk-peer-openai", "baseUrl": "https://api.peer/v1" } });
    let client = stub_client(peer);
    let mut choices = HashMap::new();
    choices.insert(
        "serviceConfig:openai".to_string(),
        ConflictChoice::Overwrite,
    );

    // Without keys: the stale `note` is still cleared, and only the local
    // `apiKey` survives the overwrite.
    let summary = apply_peer_model_settings(&client, &settings, "peer-b", false, &choices)
        .await
        .unwrap();
    assert_eq!(summary.overwritten, 1);
    let configs = stored_json(&settings, "serviceConfigs").await;
    assert_eq!(
        configs["openai"],
        json!({ "apiKey": "sk-local-openai", "baseUrl": "https://api.peer/v1" }),
        "the stale `note` must be gone; the local key must survive"
    );
    let preview = preview_peer_model_settings(&client, &settings, "peer-b", false)
        .await
        .unwrap();
    assert!(
        !preview
            .conflicts
            .iter()
            .any(|entry| entry.kind == "serviceConfig" && entry.key == "openai"),
        "the overwritten entry must compare equal without keys: {:?}",
        preview.conflicts
    );
    cleanup(&dir);
}
