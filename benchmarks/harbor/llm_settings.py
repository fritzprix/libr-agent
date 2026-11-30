"""LLM settings sync from the primary LibrAgent profile into a bench run DB."""

from __future__ import annotations

import json
import sqlite3
import time
from pathlib import Path

# Settings rows that decide which model or endpoint a session calls. They follow the
# primary profile on every launch instead of staying frozen at seed time.
LLM_SETTING_KEYS = (
    "serviceConfigs",
    "customProviders",
    "preferredModel",
    "fallbackModel",
    "complexityModelMapping",
    "temperatureOverrideEnabled",
    "temperature",
)


def json_or_none(raw: object) -> object:
    if not isinstance(raw, str):
        return None
    try:
        return json.loads(raw)
    except ValueError:
        return None


def sync_llm_settings(source_db: Path, run_db: Path) -> dict[str, object]:
    """Copy LLM settings rows from the primary DB (read-only) into the run copy.

    Rows the primary profile does not have are removed from the run copy, so the seed's
    old values never survive. Returns the effective settings with API keys reduced to
    ``has_api_key`` flags.
    """
    source = sqlite3.connect(f"file:{source_db}?mode=ro", uri=True)
    try:
        rows = {
            key: value
            for key, value in source.execute(
                f"SELECT key, value FROM settings WHERE key IN ({','.join('?' for _ in LLM_SETTING_KEYS)})",
                LLM_SETTING_KEYS,
            )
        }
    finally:
        source.close()

    now_ms = int(time.time() * 1000)
    dest = sqlite3.connect(run_db)
    try:
        for key in LLM_SETTING_KEYS:
            if key in rows:
                dest.execute(
                    "INSERT INTO settings(key, value, created_at, updated_at) VALUES (?, ?, ?, ?) "
                    "ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                    (key, rows[key], now_ms, now_ms),
                )
            else:
                dest.execute("DELETE FROM settings WHERE key = ?", (key,))
        dest.commit()
    finally:
        dest.close()

    return describe_llm_settings({key: json_or_none(rows.get(key)) for key in LLM_SETTING_KEYS})


def describe_llm_settings(values: dict[str, object]) -> dict[str, object]:
    """Summarize LLM settings for run output. Never includes API keys."""

    def choice(value: object) -> str | None:
        if isinstance(value, dict) and value.get("provider") and value.get("model"):
            return f"{value['provider']}/{value['model']}"
        return None

    mapping = values.get("complexityModelMapping")
    complexity = {
        level: choice(mapping.get(level)) if isinstance(mapping, dict) else None
        for level in ("low", "normal", "high")
    }
    services = values.get("serviceConfigs")
    configured_services = {
        name: {"base_url": cfg.get("baseUrl") or None, "has_api_key": bool(cfg.get("apiKey"))}
        for name, cfg in (services.items() if isinstance(services, dict) else [])
        if isinstance(cfg, dict) and (cfg.get("apiKey") or cfg.get("baseUrl"))
    }
    custom = values.get("customProviders")
    custom_providers = [
        {
            "id": item.get("id"),
            "name": item.get("name"),
            "base_url": item.get("baseUrl"),
            "has_api_key": bool(item.get("apiKey")),
        }
        for item in (custom if isinstance(custom, list) else [])
        if isinstance(item, dict)
    ]
    preferred = choice(values.get("preferredModel"))
    fallback = choice(values.get("fallbackModel"))
    in_effect = sorted({m for m in [preferred, fallback, *complexity.values()] if m})
    return {
        "preferred_model": preferred,
        "fallback_model": fallback,
        "complexity_model_mapping": complexity,
        "models_in_effect": in_effect,
        "mixed_models": len(in_effect) > 1,
        "service_configs": configured_services,
        "custom_providers": custom_providers,
        "temperature_override_enabled": values.get("temperatureOverrideEnabled"),
        "temperature": values.get("temperature"),
    }
