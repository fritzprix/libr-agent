"""Isolated LibrAgent instance for Harbor benchmark runs.

Benchmarks that install MCP servers or skills mutate the LibrAgent host. Running
them against the primary profile leaks state across runs (an "install X" task
passes or fails depending on what earlier runs or the user left behind) and can
touch the user's real configuration.

This module builds a pruned *seed* database from the primary profile once, then
launches the app binary against a fresh copy of that seed for every job:

    python -m benchmarks.harbor.isolated_instance seed \
        --assistant-id <uuid> --port 3031
    python -m benchmarks.harbor.isolated_instance launch --app-bin src-tauri/target/release/libragent
    pnpm bench:layman --api-url http://localhost:3031/api --assistant-id <uuid>
    python -m benchmarks.harbor.isolated_instance stop

The source database is only ever opened read-only.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import os
import secrets
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import time
import urllib.error
import urllib.request
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path

from . import win_process

APP_IDENTIFIER = "com.fritzprix.libragent"
DB_FILE_NAME = "libragent_v2.db"
DEFAULT_PORT = 3031
IS_WINDOWS = sys.platform == "win32"
# Windows only: job object holding the whole instance tree. The per-launch
# token in the name is what stop() authenticates against - never a process
# name match. See win_process.py.
INSTANCE_META_FILE_NAME = "instance.json"


def safe_print(*args: object, **kwargs: object) -> None:
    """``print`` that survives a closed or broken stdout/stderr.

    When the controlling terminal goes away every ``print`` raises
    ``OSError: [Errno 5]``; diagnostics must not kill a trial or a run.
    """
    try:
        print(*args, **kwargs)  # type: ignore[call-overload]
    except (OSError, ValueError):
        pass
DEFAULT_ROOT = Path(".libragent/work/bench-instance")
# Set by `run-harbor-bench.cjs --isolated`; the Harbor adapter relaunches the
# instance from the seed before every trial when the app binary is given.
INSTANCE_APP_BIN_ENV = "LIBRAGENT_BENCH_INSTANCE_APP_BIN"
INSTANCE_ROOT_ENV = "LIBRAGENT_BENCH_INSTANCE_ROOT"
# The app's own key variables (src-tauri/src/server/api_key.rs). A non-isolated
# run has no per-launch key file, so it reads the key from these instead.
ENV_KEY_VAR = "LIBRAGENT_SESSION_API_KEY"
ENV_KEY_FILE_VAR = "LIBRAGENT_SESSION_API_KEY_FILE"
# "1" means the instance is isolated against host-workspace sessions. Linux:
# a bubblewrap sandbox - filesystem read-only except the run dir, HOME and
# /tmp throwaway, the run dir's app/ mounted at /app (the workdir host-mode
# tasks refer to). Windows: no bubblewrap; the isolated instance itself is the
# safety condition (named job object + redirected profiles), so launch skips
# the bwrap path and the task workspace is the run dir's app/ directly.
INSTANCE_SANDBOX_ENV = "LIBRAGENT_BENCH_INSTANCE_SANDBOX"
SANDBOX_WORKDIR = "/app"
DEFAULT_LAUNCH_TIMEOUT_SEC = 120.0


class InstanceError(RuntimeError):
    """Bench instance cannot be seeded, launched, or stopped."""

# Child tables before parents so deletes never depend on FK cascade settings.
RUNTIME_STATE_TABLES: tuple[str, ...] = (
    "pending_queue",
    "compact_contexts",
    "messages",
    "message_index_meta",
    "planning_todos",
    "planning_goals",
    "planning_scratchpad",
    "sessions",
    "chunks",
    "contents",
    "stores",
    "scheduled_tasks",
    "knowledge_chunk_entities",
    "knowledge_relationships",
    "knowledge_entities",
    "knowledge_chunks_v2",
    "knowledge",
)

# External-content FTS5 indexes rebuilt after their base tables are emptied.
# `knowledge_vectors` (vec0) cannot be edited without the sqlite-vec extension;
# orphaned vectors are harmless because search inner-joins chunks to vectors and
# chunk ids are AUTOINCREMENT (never reused).
FTS_INDEXES: tuple[str, ...] = ("knowledge_fts", "knowledge_chunks_fts")


@dataclass(frozen=True)
class InstanceLayout:
    root: Path

    @property
    def seed_db(self) -> Path:
        return self.root / "seed" / DB_FILE_NAME

    @property
    def seed_meta(self) -> Path:
        return self.root / "seed" / "seed.json"

    @property
    def run_dir(self) -> Path:
        return self.root / "run"

    @property
    def xdg_data(self) -> Path:
        return self.run_dir / "xdg-data"

    @property
    def home_dir(self) -> Path:
        return self.run_dir / "home"

    @property
    def tmp_dir(self) -> Path:
        return self.run_dir / "tmp"

    @property
    def app_dir(self) -> Path:
        """Host side of the sandbox's ``/app`` workspace."""
        return self.run_dir / "app"

    @property
    def data_dir(self) -> Path:
        return self.xdg_data / APP_IDENTIFIER

    @property
    def db_path(self) -> Path:
        return self.data_dir / DB_FILE_NAME

    @property
    def pid_file(self) -> Path:
        return self.root / "instance.pid"

    @property
    def instance_meta(self) -> Path:
        """Windows launch manifest (pid, creation time, job token); see :func:`read_instance_meta`."""
        return self.root / INSTANCE_META_FILE_NAME

    @property
    def log_file(self) -> Path:
        return self.root / "instance.log"

    @property
    def api_key_file(self) -> Path:
        """Session API key of the running instance (0600), for the harness only."""
        return self.root / "session_api_key"

    @property
    def api_header_file(self) -> Path:
        """``Authorization`` header line for ``curl -H @file`` (0600); keeps the key out of argv."""
        return self.root / "session_api_header"

    @property
    def app_key_input(self) -> Path:
        """Key handed to the app via LIBRAGENT_SESSION_API_KEY_FILE; the app reads and deletes it."""
        return self.run_dir / "session_api_key.in"

    @property
    def llm_settings_file(self) -> Path:
        """Secret-free record of the LLM settings the last launch ran with."""
        return self.root / "llm_settings.json"


def default_source_db() -> Path:
    if IS_WINDOWS:
        # dirs::data_dir() on Windows (src-tauri/src/profile.rs) is the
        # Roaming AppData folder, so that is where the primary profile lives.
        appdata = os.environ.get("APPDATA") or str(Path.home() / "AppData" / "Roaming")
        return Path(appdata) / APP_IDENTIFIER / DB_FILE_NAME
    data_home = os.environ.get("XDG_DATA_HOME") or str(Path.home() / ".local" / "share")
    return Path(data_home) / APP_IDENTIFIER / DB_FILE_NAME


def _existing_tables(conn: sqlite3.Connection) -> set[str]:
    rows = conn.execute("SELECT name FROM sqlite_master WHERE type = 'table'").fetchall()
    return {row[0] for row in rows}


def referenced_mcp_server_ids(conn: sqlite3.Connection, assistant_id: str) -> list[str]:
    row = conn.execute("SELECT config FROM assistants WHERE id = ?", (assistant_id,)).fetchone()
    if row is None:
        raise InstanceError(f"Assistant '{assistant_id}' not found in source database")
    config = json.loads(row[0] or "{}")
    ids = config.get("mcpServerIds") or []
    return [server_id for server_id in ids if isinstance(server_id, str)]


def prune_seed(conn: sqlite3.Connection, *, assistant_id: str, port: int) -> dict[str, object]:
    """Strip runtime/user state from a seed copy. Returns a summary for seed.json."""
    tables = _existing_tables(conn)
    kept_servers = referenced_mcp_server_ids(conn, assistant_id)

    cleared: dict[str, int] = {}
    for table in RUNTIME_STATE_TABLES:
        if table in tables:
            cleared[table] = conn.execute(f'DELETE FROM "{table}"').rowcount

    placeholders = ",".join("?" for _ in kept_servers)
    if kept_servers:
        removed = conn.execute(
            f"DELETE FROM mcp_servers WHERE id NOT IN ({placeholders})", kept_servers
        ).rowcount
    else:
        removed = conn.execute("DELETE FROM mcp_servers").rowcount
    cleared["mcp_servers"] = removed

    for index in FTS_INDEXES:
        if index in tables:
            conn.execute(f"INSERT INTO \"{index}\"(\"{index}\") VALUES('rebuild')")

    row = conn.execute("SELECT value FROM settings WHERE key = 'systemSettings'").fetchone()
    system_settings = json.loads(row[0]) if row and row[0] else {}
    system_settings["httpServerPort"] = port
    system_settings["httpServerExpose"] = False
    system_settings["preventSleepDuringAgentWork"] = False
    now_ms = int(time.time() * 1000)
    if row:
        conn.execute(
            "UPDATE settings SET value = ?, updated_at = ? WHERE key = 'systemSettings'",
            (json.dumps(system_settings), now_ms),
        )
    else:
        conn.execute(
            "INSERT INTO settings(key, value, created_at, updated_at) VALUES ('systemSettings', ?, ?, ?)",
            (json.dumps(system_settings), now_ms, now_ms),
        )
    conn.commit()

    return {
        "assistant_id": assistant_id,
        "port": port,
        "kept_mcp_server_ids": kept_servers,
        "cleared_rows": cleared,
    }


def build_seed(source_db: Path, layout: InstanceLayout, *, assistant_id: str, port: int) -> dict[str, object]:
    if not source_db.is_file():
        raise InstanceError(f"Source database not found: {source_db}")
    layout.seed_db.parent.mkdir(parents=True, exist_ok=True)
    if layout.seed_db.exists():
        layout.seed_db.unlink()

    source = sqlite3.connect(f"file:{source_db}?mode=ro", uri=True)
    try:
        dest = sqlite3.connect(layout.seed_db)
        try:
            source.backup(dest)
            summary = prune_seed(dest, assistant_id=assistant_id, port=port)
            dest.execute("VACUUM")
        finally:
            dest.close()
    finally:
        source.close()

    summary["source_db"] = str(source_db)
    summary["created_at_ms"] = int(time.time() * 1000)
    layout.seed_meta.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    return summary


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


def _json_or_none(raw: object) -> object:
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

    return describe_llm_settings({key: _json_or_none(rows.get(key)) for key in LLM_SETTING_KEYS})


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


def _llm_source_db(layout: InstanceLayout) -> Path:
    """Primary DB the LLM settings follow: the seed's recorded source, else the default."""
    if layout.seed_meta.is_file():
        recorded = _json_or_none(layout.seed_meta.read_text(encoding="utf-8"))
        if isinstance(recorded, dict) and recorded.get("source_db"):
            return Path(str(recorded["source_db"]))
    return default_source_db()


def apply_prod_llm_settings(layout: InstanceLayout) -> dict[str, object]:
    """Refresh the run copy's LLM settings from the primary profile and record them."""
    source_db = _llm_source_db(layout)
    if not source_db.is_file():
        raise InstanceError(
            f"Primary database not found: {source_db}. LLM settings must follow the prod app; "
            "pass --source-db to 'seed' or start the prod app once."
        )
    summary = sync_llm_settings(source_db, layout.db_path)
    summary["source_db"] = str(source_db)
    layout.llm_settings_file.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    return summary


def _read_seed_port(layout: InstanceLayout) -> int:
    if not layout.seed_meta.is_file():
        raise InstanceError(f"No seed at {layout.seed_db}. Run the 'seed' command first.")
    return int(json.loads(layout.seed_meta.read_text(encoding="utf-8"))["port"])


def _ensure_not_primary_profile(layout: InstanceLayout) -> None:
    primary = default_source_db().parent.resolve()
    if layout.data_dir.resolve() == primary:
        raise InstanceError(f"Refusing to use the primary data dir as a bench instance: {primary}")


def _windows_user_profile(layout: InstanceLayout) -> Path:
    """Redirected ``USERPROFILE``/``HOME`` for a Windows bench instance (#3114)."""
    return layout.run_dir / "user-profile"


def _ensure_windows_profile_dirs(layout: InstanceLayout) -> tuple[Path, Path]:
    """Create ``AppData\\Roaming`` and ``AppData\\Local`` under the redirected profile."""
    profile = _windows_user_profile(layout)
    roaming = profile / "AppData" / "Roaming"
    local = profile / "AppData" / "Local"
    roaming.mkdir(parents=True, exist_ok=True)
    local.mkdir(parents=True, exist_ok=True)
    return roaming, local


def reset_run_dir(layout: InstanceLayout) -> None:
    _ensure_not_primary_profile(layout)
    if layout.run_dir.exists():
        shutil.rmtree(layout.run_dir)
    layout.data_dir.mkdir(parents=True)
    for directory in (layout.home_dir, layout.tmp_dir, layout.app_dir):
        directory.mkdir()
    if IS_WINDOWS:
        # instance_env may have created these earlier; recreate after the wipe.
        _ensure_windows_profile_dirs(layout)
    shutil.copy2(layout.seed_db, layout.db_path)


def sandbox_enabled(env: dict[str, str]) -> bool:
    return env.get(INSTANCE_SANDBOX_ENV, "").strip() == "1"


def sandbox_command(layout: InstanceLayout, app_bin: Path, env: dict[str, str]) -> list[str]:
    """bubblewrap argv that runs ``app_bin`` with only the run dir writable.

    The sandbox has its own PID namespace, so every process started in it,
    detached daemons included, ends with the instance and is not visible to
    the next trial. No ``--die-with-parent``: the parent is the short-lived
    ``launch`` process, and the instance must outlive it.
    """
    run_dir = str(layout.run_dir.resolve())
    command = [
        "bwrap",
        "--unshare-pid",
        "--ro-bind", "/", "/",
        "--proc", "/proc",  # this namespace's procfs, not the host's
        "--dev-bind", "/dev", "/dev",
        "--bind", run_dir, run_dir,
        "--bind", str(layout.tmp_dir.resolve()), "/tmp",
        "--ro-bind-try", "/tmp/.X11-unix", "/tmp/.X11-unix",
        "--bind", str(layout.app_dir.resolve()), SANDBOX_WORKDIR,
    ]  # fmt: skip
    runtime_dir = env.get("XDG_RUNTIME_DIR")
    if runtime_dir:
        # Wayland, D-Bus and WebKit sockets live here.
        command += ["--bind-try", runtime_dir, runtime_dir]
    return [*command, "--", str(app_bin.resolve())]


def _check_sandbox_available() -> None:
    if IS_WINDOWS:
        raise InstanceError(
            f"{INSTANCE_SANDBOX_ENV}=1 uses bubblewrap (bwrap), which is Linux-only."
        )
    if shutil.which("bwrap") is None:
        raise InstanceError("Host-mode sandbox needs bubblewrap (bwrap) on PATH.")
    if not Path(SANDBOX_WORKDIR).is_dir():
        raise InstanceError(
            f"Host-mode sandbox mounts its workspace over {SANDBOX_WORKDIR}, which must exist "
            f"(sudo mkdir {SANDBOX_WORKDIR})."
        )
    probe = subprocess.run(
        ["bwrap", "--ro-bind", "/", "/", "--", "true"], capture_output=True, text=True, check=False
    )
    if probe.returncode != 0:
        raise InstanceError(
            "bwrap cannot create a sandbox here "
            f"({probe.stderr.strip() or probe.returncode}). On Ubuntu, unprivileged user "
            "namespaces need an AppArmor profile for /usr/bin/bwrap."
        )


def instance_env(layout: InstanceLayout, base: dict[str, str] | None = None) -> dict[str, str]:
    env = dict(os.environ if base is None else base)
    if sandbox_enabled(env) and not IS_WINDOWS:
        # Linux-only: Windows redirects HOME/USERPROFILE in the IS_WINDOWS
        # block below (into run_dir/user-profile with AppData folders).
        real_home = env.get("HOME") or str(Path.home())
        # Docker CLI resolves credentials and contexts from $HOME/.docker.
        env.setdefault("DOCKER_CONFIG", str(Path(real_home) / ".docker"))
        env["HOME"] = str(layout.home_dir.resolve())
    if os.environ.get("LIBRAGENT_E2E_CONTROL") == "1":
        env["LIBRAGENT_E2E_CONTROL"] = "1"
        # The bench needs a debug binary, and in unoptimized debug code
        # `POST /api/sessions` overflows the default 2 MiB tokio worker stack.
        # This happens without the E2E routes too, so it is not caused by the
        # route chain (#2637).
        try:
            parent_stack = int(env.get("RUST_MIN_STACK", "0"))
        except ValueError:
            parent_stack = 0
        env["RUST_MIN_STACK"] = str(max(parent_stack, 16 * 1024 * 1024))

    env.update(
        {
            "LIBRAGENT_DATA_DIR": str(layout.data_dir.resolve()),
            "LIBRAGENT_DB_PATH": str(layout.db_path.resolve()),
            "LIBRAGENT_PROFILE": "prod",
            # Isolates WebView storage and any XDG-scoped app state as well.
            "XDG_DATA_HOME": str(layout.xdg_data.resolve()),
            "XDG_CACHE_HOME": str((layout.run_dir / "xdg-cache").resolve()),
            "XDG_CONFIG_HOME": str((layout.run_dir / "xdg-config").resolve()),
        }
    )
    if IS_WINDOWS:
        # Capture the real profile before redirect so Docker CLI still finds
        # credentials under the host user's ~/.docker (S1.1), and so smoke
        # tests can fingerprint the unredirected LibrAgent AppData trees.
        real_profile = env.get("USERPROFILE") or env.get("HOME") or str(Path.home())
        env.setdefault("DOCKER_CONFIG", str(Path(real_profile) / ".docker"))
        # dirs::data_dir()/data_local_dir() (src-tauri/src/profile.rs and the
        # WebView data) resolve to APPDATA / LOCALAPPDATA on Windows. Redirect
        # USERPROFILE/HOME into the run dir and point AppData at folders under
        # that profile so the primary Roaming/Local trees are never touched
        # (#3114 amended criterion 3). LIBRAGENT_DATA_DIR / LIBRAGENT_DB_PATH
        # still own the app's DB; real_profile_libragent_fingerprint() proves
        # a start/stop cycle writes nothing into the host profile.
        roaming, local = _ensure_windows_profile_dirs(layout)
        profile = _windows_user_profile(layout).resolve()
        env["USERPROFILE"] = str(profile)
        env["HOME"] = str(profile)
        env["APPDATA"] = str(roaming.resolve())
        env["LOCALAPPDATA"] = str(local.resolve())
        env["TEMP"] = str(layout.tmp_dir.resolve())
        env["TMP"] = str(layout.tmp_dir.resolve())
    return env


def _dir_fingerprint(target: Path) -> tuple[int, int, int]:
    """``(files, total_bytes, newest_mtime_ns)`` of ``target``; ``(0, 0, 0)`` when absent."""
    if not target.is_dir():
        return (0, 0, 0)
    files = 0
    total_bytes = 0
    newest = 0
    for path in target.rglob("*"):
        try:
            stat = path.stat()
        except OSError:
            continue
        if path.is_file():
            files += 1
            total_bytes += stat.st_size
            newest = max(newest, stat.st_mtime_ns)
    return (files, total_bytes, newest)


def libragent_home_fingerprint(home: Path | None = None) -> tuple[int, int, int]:
    """``(files, total_bytes, newest_mtime_ns)`` of ``~/.libragent``; ``(0, 0, 0)`` when absent.

    When ``home`` is omitted this fingerprints ``Path.home() / ".libragent"`` —
    the caller's process home, which on Windows may already be redirected if
    ``instance_env`` mutated the environment. Prefer
    :func:`real_profile_libragent_fingerprint` for before/after smoke checks
    against the unredirected host profile (#3114).
    """
    target = home if home is not None else Path.home() / ".libragent"
    return _dir_fingerprint(target)


def real_profile_libragent_fingerprint(
    env: Mapping[str, str] | None = None,
) -> dict[str, tuple[int, int, int]]:
    """Fingerprint LibrAgent dirs under the *unredirected* user profile.

    Resolves paths from ``env`` (or ``os.environ``) **before** any
    :func:`instance_env` redirect: ``~/.libragent``,
    ``%APPDATA%\\com.fritzprix.libragent``, and
    ``%LOCALAPPDATA%\\com.fritzprix.libragent``. Smoke tests compare the
    returned dict before and after a start/stop cycle (#3114).
    """
    base = dict(os.environ if env is None else env)
    home = Path(base.get("USERPROFILE") or base.get("HOME") or Path.home())
    appdata = Path(base["APPDATA"]) if base.get("APPDATA") else home / "AppData" / "Roaming"
    local = (
        Path(base["LOCALAPPDATA"])
        if base.get("LOCALAPPDATA")
        else home / "AppData" / "Local"
    )
    return {
        "dot_libragent": _dir_fingerprint(home / ".libragent"),
        "roaming": _dir_fingerprint(appdata / APP_IDENTIFIER),
        "local": _dir_fingerprint(local / APP_IDENTIFIER),
    }


def _port_in_use(port: int) -> bool:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        return sock.connect_ex(("127.0.0.1", port)) == 0


_KEY_ALPHABET = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"


def _write_private(path: Path, text: str) -> None:
    path.unlink(missing_ok=True)
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as handle:
        handle.write(text)


def issue_api_key(layout: InstanceLayout) -> str:
    """A fresh Session API key for one launch (same format as the app's generated keys).

    The instance requires it on every main-API request; the app never hands it to
    containers. The harness reads its copy through :func:`auth_headers`.
    """
    key = "libr_" + "".join(secrets.choice(_KEY_ALPHABET) for _ in range(43))
    _write_private(layout.api_key_file, key)
    _write_private(layout.api_header_file, f"Authorization: Bearer {key}\n")
    _write_private(layout.app_key_input, key)
    return key


def auth_headers(layout: InstanceLayout) -> dict[str, str]:
    """``Authorization`` header for the running instance, or none if it has no key."""
    try:
        key = layout.api_key_file.read_text(encoding="utf-8").strip()
    except OSError:
        return {}
    return {"Authorization": f"Bearer {key}"} if key else {}


class BenchAuthError(RuntimeError):
    """No usable Session API key was supplied, so a key-protected API will return 401."""


def read_env_api_key(environ: Mapping[str, str] | None = None) -> str:
    """Session API key supplied through the environment, or ``""`` when there is none.

    ``LIBRAGENT_SESSION_API_KEY_FILE`` wins over ``LIBRAGENT_SESSION_API_KEY``, matching
    the app's own precedence (``src-tauri/src/server/api_key.rs::resolve_env_key``), so a
    launcher that sets both sends the key the app actually enforces.

    The path is only a pointer. The app reads and deletes that file at startup, so the
    bench must not consume it: it has to stay available for the next launch.
    """
    env = os.environ if environ is None else environ

    file_path = (env.get(ENV_KEY_FILE_VAR) or "").strip()
    if file_path:
        try:
            key = Path(file_path).read_text(encoding="utf-8").strip()
        except OSError as exc:
            raise BenchAuthError(
                f"{ENV_KEY_FILE_VAR} points at {file_path!r}, which could not be read "
                f"({exc.strerror or exc}). Point it at a readable file that holds the key."
            ) from exc
        if not key:
            raise BenchAuthError(
                f"{ENV_KEY_FILE_VAR} ({file_path}) is empty. Write the key to it, or set "
                f"{ENV_KEY_VAR} instead."
            )
        return key

    return (env.get(ENV_KEY_VAR) or "").strip()


def resolve_env_auth_headers(
    environ: Mapping[str, str] | None = None,
) -> dict[str, str]:
    """``Authorization`` header for a live key-protected API, or ``{}`` when no key is set.

    Used when the bench talks to an app it did not launch (the non-isolated path), where
    there is no per-launch ``auth_headers`` file to read.
    """
    key = read_env_api_key(environ)
    return {"Authorization": f"Bearer {key}"} if key else {}


def _wait_healthy(
    port: int, timeout_sec: float, process: subprocess.Popen[bytes], headers: dict[str, str]
) -> bool:
    deadline = time.monotonic() + timeout_sec
    request = urllib.request.Request(f"http://127.0.0.1:{port}/api/health", headers=headers)
    while time.monotonic() < deadline:
        if process.poll() is not None:
            return False
        try:
            with urllib.request.urlopen(request, timeout=2) as response:
                if response.status == 200:
                    return True
        except (urllib.error.URLError, OSError):
            pass
        time.sleep(1)
    return False


def _read_pid(layout: InstanceLayout) -> int | None:
    try:
        return int(layout.pid_file.read_text(encoding="utf-8").strip())
    except (OSError, ValueError):
        return None


def read_instance_meta(layout: InstanceLayout) -> dict[str, object] | None:
    """Windows launch manifest (pid, creation time, job name), or None."""
    try:
        meta = json.loads(layout.instance_meta.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    return meta if isinstance(meta, dict) else None


def _write_instance_meta(
    layout: InstanceLayout, *, pid: int, created: int | None, job_name: str
) -> None:
    layout.instance_meta.unlink(missing_ok=True)
    fd = os.open(layout.instance_meta, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as handle:
        json.dump({"pid": pid, "created": created, "job": job_name}, handle)


def _job_name(layout: InstanceLayout) -> str | None:
    meta = read_instance_meta(layout)
    job = meta.get("job") if meta else None
    return job if isinstance(job, str) and job else None


def _pid_alive(pid: int) -> bool:
    if IS_WINDOWS:
        return win_process.pid_alive(pid)
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def _recorded_created(layout: InstanceLayout) -> int | None:
    meta = read_instance_meta(layout)
    created = meta.get("created") if meta else None
    return created if isinstance(created, int) else None


def instance_running(layout: InstanceLayout) -> bool:
    """Whether the launched instance process is still running.

    An instance launched by this process becomes our zombie when it exits, and
    a zombie still answers ``kill(pid, 0)``; ``waitpid`` reaps and detects it.
    On Windows there is no /proc or waitpid, so a recycled PID is caught by
    comparing the process creation time against the launch manifest; a missing
    stamp fails closed (the instance is reported as not ours).
    """
    pid = _read_pid(layout)
    if pid is None:
        return False
    if IS_WINDOWS:
        if not win_process.pid_alive(pid):
            return False
        created = _recorded_created(layout)
        return created is not None and win_process.process_creation_time(pid) == created
    with contextlib.suppress(ChildProcessError):
        if os.waitpid(pid, os.WNOHANG)[0] == pid:
            return False
    return _pid_alive(pid) and _owns_pid(layout, pid)


def _spawn_app(layout: InstanceLayout, command: list[str], env: dict[str, str]) -> subprocess.Popen[bytes]:
    """Start the app process. A seam so tests can observe the launch without a binary.

    On Windows the process is born into a named job object (the instance's
    "data-dir token") and gets a creation-time stamp recorded in the instance
    meta, so stop() can authenticate the PID against reuse.
    """
    log = layout.log_file.open("wb")
    if IS_WINDOWS:
        # A named job object is this instance's "data-dir token": every process
        # in the tree (sidecars included) can only be stopped through the
        # per-launch job name recorded in the manifest. CREATE_NEW_PROCESS_GROUP
        # keeps console CTRL events from spilling into the runner.
        # NOTE (S1.1 decision): we deliberately do NOT launch suspended. The
        # app needs a full Tauri start before it can spawn the sidecar, so
        # suspending here would only delay the same readiness we poll for
        # after launch; a future change to the start path must keep the
        # post-launch readiness poll (do not replace it with a suspend/resume
        # assumption).
        token = secrets.token_hex(8)
        job_name = f"Local\\libragent-bench-{token}"
        job = win_process.create_job(job_name)
        try:
            process = subprocess.Popen(
                command,
                env=env,
                stdout=log,
                stderr=subprocess.STDOUT,
                creationflags=subprocess.CREATE_NEW_PROCESS_GROUP,
            )
            # Popen exposes no process handle on Windows (#3114); open our own
            # by PID with the rights AssignProcessToJobObject requires.
            handle = None
            try:
                handle = win_process.open_process_for_assignment(process.pid)
                win_process.assign_process(job, handle)
                # Keep at least one OpenJobObject handle alive across the
                # launch→stop boundary. Closing the launcher's CreateJobObject
                # handle alone removes the name from the namespace even while
                # processes remain, so terminate_job_by_name would fail and
                # stop would fall back to taskkill (#3126 G1.3).
                win_process.hold_job_open(job_name, job)
            except Exception:
                process.kill()
                # Holder (if any) dies with the job; name still openable here.
                win_process.terminate_job_by_name(job_name)
                raise
            finally:
                if handle is not None:
                    win_process.close_handle(handle)
        finally:
            # Safe only after hold_job_open has its own handle on the name.
            win_process.close_handle(job)
        created = win_process.process_creation_time(process.pid)
        if created is None:
            # Without the creation-time stamp, stop() could never tell this
            # PID from a recycled one, so tear down what we just started.
            process.kill()
            win_process.terminate_job_by_name(job_name)
            raise InstanceError(
                f"Could not read the creation time of pid {process.pid}; refusing to run "
                "an instance that stop() could not authenticate against PID reuse."
            )
        _write_instance_meta(
            layout,
            pid=process.pid,
            created=created,
            job_name=job_name,
        )
        return process
    return subprocess.Popen(
        command,
        env=env,
        stdout=log,
        stderr=subprocess.STDOUT,
        start_new_session=True,
    )


def _start(
    layout: InstanceLayout, app_bin: Path, *, timeout_sec: float, reset_run: bool
) -> int:
    """Launch the instance on the current run dir; ``reset_run`` rebuilds it from the seed."""
    port = _read_seed_port(layout)
    existing = _read_pid(layout)
    if existing is not None and _pid_alive(existing):
        raise InstanceError(f"Bench instance already running (pid {existing}). Run 'stop' first.")
    if _port_in_use(port):
        raise InstanceError(f"Port {port} is already in use; the bench instance would fall back to another port.")
    if not app_bin.is_file():
        raise InstanceError(f"App binary not found: {app_bin}")
    env = instance_env(layout)
    # On Windows the sandbox flag means "isolated instance is the safety
    # condition" (job object + redirected profiles, set unconditionally below),
    # so there is no bubblewrap to check or wrap with.
    if sandbox_enabled(env) and not IS_WINDOWS:
        _check_sandbox_available()

    if reset_run:
        reset_run_dir(layout)
    issue_api_key(layout)
    env["LIBRAGENT_SESSION_API_KEY_FILE"] = str(layout.app_key_input.resolve())
    llm = apply_prod_llm_settings(layout)
    command = (
        sandbox_command(layout, app_bin, env)
        if sandbox_enabled(env) and not IS_WINDOWS
        else [str(app_bin.resolve())]
    )
    process = _spawn_app(layout, command, env)
    layout.pid_file.write_text(str(process.pid), encoding="utf-8")

    if not _wait_healthy(port, timeout_sec, process, auth_headers(layout)):
        stop(layout)
        raise InstanceError(f"Bench instance did not become healthy on port {port}; see {layout.log_file}")
    safe_print(f"Bench instance ready: pid={process.pid} api_url=http://localhost:{port}/api")
    safe_print(f"Data dir: {layout.data_dir.resolve()}")
    safe_print(
        f"LLM settings from {llm['source_db']}: models={', '.join(llm['models_in_effect']) or 'none'}"  # type: ignore[arg-type]
        + (" (MIXED)" if llm["mixed_models"] else "")
    )
    return process.pid


def launch(layout: InstanceLayout, app_bin: Path, *, timeout_sec: float) -> int:
    return _start(layout, app_bin, timeout_sec=timeout_sec, reset_run=True)


def instance_pids(layout: InstanceLayout, proc_root: Path = Path("/proc")) -> list[int]:
    """PIDs that inherited this instance's data dir, including detached sidecars.

    The browser sidecar runs in its own process group, so killing the app's group
    leaves it (and its Chromium) writing into the run dir. Windows has no /proc:
    the named job object already contains every instance process, so the stop
    path there uses :func:`_stop_windows` instead and this returns nothing.
    """
    if IS_WINDOWS:
        return []
    marker = f"LIBRAGENT_DATA_DIR={layout.data_dir.resolve()}".encode()
    pids: list[int] = []
    if not proc_root.is_dir():
        return pids
    own_pid = str(os.getpid())
    for entry in proc_root.iterdir():
        if not entry.name.isdigit() or entry.name == own_pid:
            continue
        try:
            environ = (entry / "environ").read_bytes()
        except OSError:
            continue
        if marker in environ.split(b"\0"):
            pids.append(int(entry.name))
    return pids


def _terminate(pids: list[int], grace_sec: float) -> None:
    for pid in pids:
        with contextlib.suppress(ProcessLookupError):
            os.kill(pid, signal.SIGTERM)
    deadline = time.monotonic() + grace_sec
    while time.monotonic() < deadline and any(_pid_alive(pid) for pid in pids):
        time.sleep(0.2)
    for pid in pids:
        if _pid_alive(pid):
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)


def _owns_pid(layout: InstanceLayout, pid: int, proc_root: Path = Path("/proc")) -> bool:
    """False when pid.pid is stale and its PID now belongs to an unrelated process.

    Without /proc (macOS) ownership cannot be checked, so the recorded PID is
    trusted. On Windows ownership is the launch manifest and fails closed: the
    creation-time stamp must exist and match the process behind the PID, so a
    manifest that is missing or unreadable never authorizes a taskkill.
    """
    if IS_WINDOWS:
        created = _recorded_created(layout)
        return created is not None and win_process.process_creation_time(pid) == created
    if not proc_root.is_dir():
        return True
    return pid in instance_pids(layout, proc_root=proc_root)


def _stop_windows(layout: InstanceLayout, *, grace_sec: float) -> None:
    """Stop the Windows instance tree via its named job object.

    ``taskkill /PID`` (no /F) first gives the GUI a chance to shut down
    cleanly; the job termination then guarantees every remaining process in
    the tree dies, which is exactly what detached sidecars need.
    """
    pid = _read_pid(layout)
    job_name = _job_name(layout)
    owned = pid is not None and _pid_alive(pid) and _owns_pid(layout, pid)
    stopped_graceful = False
    if owned and pid is not None and grace_sec > 0:
        subprocess.run(
            ["taskkill", "/PID", str(pid)], capture_output=True, check=False, timeout=30
        )
        deadline = time.monotonic() + grace_sec
        while time.monotonic() < deadline and _pid_alive(pid):
            time.sleep(0.5)
        stopped_graceful = not _pid_alive(pid)
        if stopped_graceful:
            safe_print(f"Stopped bench instance (pid {pid}, graceful taskkill).")
    if stopped_graceful:
        # The root died gracefully; sweep the job anyway for detached sidecars.
        if job_name:
            swept = win_process.terminate_job_by_name(job_name)
            safe_print(
                f"Job object {job_name}: {'swept (a sidecar or leftover was still alive)' if swept else 'no job (nothing left to sweep)'}."
            )
        else:
            safe_print("No job object name in the instance meta; no sidecar sweep performed.")
    elif job_name and win_process.terminate_job_by_name(job_name):
        safe_print(f"Stopped bench instance tree via job object ({job_name}).")
    elif owned and pid is not None:
        subprocess.run(
            ["taskkill", "/F", "/T", "/PID", str(pid)], capture_output=True, check=False, timeout=30
        )
        safe_print(f"Stopped bench instance (pid {pid}, forced taskkill fallback).")
    else:
        safe_print("No running bench instance.")
    layout.pid_file.unlink(missing_ok=True)
    layout.instance_meta.unlink(missing_ok=True)


def stop(layout: InstanceLayout, *, grace_sec: float = 10.0) -> None:
    """Stop this bench instance only.

    Kills the PID recorded at launch when that PID still belongs to this
    data dir, plus processes whose environment contains this instance's
    ``LIBRAGENT_DATA_DIR``. Never selects a process by the ``libragent`` name.
    """
    if IS_WINDOWS:
        _stop_windows(layout, grace_sec=grace_sec)
        return
    pid = _read_pid(layout)
    if pid is not None and _pid_alive(pid) and _owns_pid(layout, pid):
        with contextlib.suppress(ProcessLookupError):
            os.killpg(pid, signal.SIGTERM)
        deadline = time.monotonic() + grace_sec
        while time.monotonic() < deadline and _pid_alive(pid):
            time.sleep(0.5)
        if _pid_alive(pid):
            with contextlib.suppress(ProcessLookupError):
                os.killpg(pid, signal.SIGKILL)
        safe_print(f"Stopped bench instance (pid {pid}).")
    else:
        safe_print("No running bench instance.")
    layout.pid_file.unlink(missing_ok=True)

    strays = instance_pids(layout)
    if strays:
        _terminate(strays, grace_sec)
        safe_print(f"Stopped {len(strays)} detached bench process(es): {strays}")


def relaunch(layout: InstanceLayout, app_bin: Path, *, timeout_sec: float = DEFAULT_LAUNCH_TIMEOUT_SEC) -> int:
    """Stop any running instance and start a new one on a fresh copy of the seed."""
    stop(layout)
    port = _read_seed_port(layout)
    deadline = time.monotonic() + 10.0
    while _port_in_use(port) and time.monotonic() < deadline:
        time.sleep(0.2)
    return launch(layout, app_bin, timeout_sec=timeout_sec)


def restart(
    layout: InstanceLayout, app_bin: Path, *, timeout_sec: float = DEFAULT_LAUNCH_TIMEOUT_SEC
) -> int:
    """Restart the instance **in place**: same data dir, same run-dir state.

    Unlike :func:`relaunch`, the run dir is not rebuilt from the seed, so
    sessions, settings and files written during the run survive the restart.
    This is the restart hook for the #2731 restart-dependent rows (secrets or
    servers read back after a restart). Bench instances only — :func:`stop`
    never selects a process by name, and ``_ensure_not_primary_profile`` in
    :func:`reset_run_dir` guards the primary profile everywhere else.
    """
    stop(layout)
    if not layout.run_dir.is_dir():
        raise InstanceError("No run dir to restart. Run 'launch' first.")
    port = _read_seed_port(layout)
    deadline = time.monotonic() + 10.0
    while _port_in_use(port) and time.monotonic() < deadline:
        time.sleep(0.2)
    return _start(layout, app_bin, timeout_sec=timeout_sec, reset_run=False)


def set_window(
    layout: InstanceLayout,
    *,
    width: int | None = None,
    height: int | None = None,
    visible: bool | None = None,
) -> None:
    """Show/hide or resize the **bench instance's** window (Linux/X11 via xdotool).

    Windows are selected strictly by the instance PID (``xdotool search --all
    --pid <pid>``) — never by title or class — so a user's window can never be
    matched. A stale pid file is rejected by the ownership guard (``_owns_pid``:
    data-dir match on Linux, creation-time stamp on Windows), so a PID the OS
    has since recycled never gets its windows resized or minimized. If xdotool
    is unavailable (no X11, other OS), raise :class:`InstanceError`; the S5
    Windows instance manager implements the same contract by scoping to the
    PIDs it launched, no ``/proc`` needed.
    """
    if (width is None) != (height is None):
        raise InstanceError("--width and --height must be given together.")
    if width is None and visible is None:
        raise InstanceError("Nothing to set: pass --width/--height (both) and/or --visible.")
    if width is not None and (width < 200 or (height or 0) < 200):
        raise InstanceError("Window size must be at least 200x200.")

    pid = _read_pid(layout)
    if pid is None or not _pid_alive(pid) or not _owns_pid(layout, pid):
        raise InstanceError(
            "Bench instance is not running (or its pid file is stale). Run 'launch' first."
        )
    if shutil.which("xdotool") is None:
        raise InstanceError(
            "Window control needs xdotool on PATH (X11). On Wayland enable XWayland, "
            "or run headless and set the window size via app settings instead."
        )

    actions: list[str] = []
    if width is not None and height is not None:
        actions += ["windowsize", str(width), str(height)]
    if visible is True:
        actions += ["windowmap", "windowraise"]
    elif visible is False:
        actions += ["windowminimize"]
    # --all: also match minimized/unmapped windows, so hide-then-resize works.
    result = subprocess.run(
        ["xdotool", "search", "--all", "--pid", str(pid)] + actions,
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        detail = result.stderr.strip() or f"exit {result.returncode}"
        raise InstanceError(f"Window control failed for pid {pid}: {detail}")
    safe_print(f"Window set for bench instance pid {pid}: size={width}x{height} visible={visible}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--root", type=Path, default=DEFAULT_ROOT, help="Bench instance root directory")
    sub = parser.add_subparsers(dest="command", required=True)

    seed_cmd = sub.add_parser("seed", help="Build a pruned seed DB from the primary profile (read-only)")
    seed_cmd.add_argument("--assistant-id", required=True)
    seed_cmd.add_argument("--port", type=int, default=DEFAULT_PORT)
    seed_cmd.add_argument("--source-db", type=Path, default=None)

    launch_cmd = sub.add_parser("launch", help="Start the app on a fresh copy of the seed")
    launch_cmd.add_argument("--app-bin", type=Path, required=True)
    launch_cmd.add_argument("--timeout", type=float, default=DEFAULT_LAUNCH_TIMEOUT_SEC)

    restart_cmd = sub.add_parser(
        "restart", help="Restart the instance in place (same data dir; run-dir state survives)"
    )
    restart_cmd.add_argument("--app-bin", type=Path, required=True)
    restart_cmd.add_argument("--timeout", type=float, default=DEFAULT_LAUNCH_TIMEOUT_SEC)

    window_cmd = sub.add_parser("window", help="Show/hide or resize the instance window (X11)")
    window_cmd.add_argument("--width", type=int, default=None)
    window_cmd.add_argument("--height", type=int, default=None)
    visibility = window_cmd.add_mutually_exclusive_group()
    visibility.add_argument("--visible", action="store_true", default=None)
    visibility.add_argument("--hidden", action="store_true", default=None)

    stop_cmd = sub.add_parser("stop", help="Stop the running bench instance")
    stop_cmd.add_argument("--force", action="store_true", help="SIGKILL immediately instead of waiting for a graceful exit")

    args = parser.parse_args(argv)
    layout = InstanceLayout(args.root)

    try:
        if args.command == "seed":
            summary = build_seed(
                args.source_db or default_source_db(), layout, assistant_id=args.assistant_id, port=args.port
            )
            safe_print(json.dumps(summary, indent=2))
        elif args.command == "launch":
            launch(layout, args.app_bin, timeout_sec=args.timeout)
        elif args.command == "restart":
            restart(layout, args.app_bin, timeout_sec=args.timeout)
        elif args.command == "window":
            visible = True if args.visible else (False if args.hidden else None)
            set_window(layout, width=args.width, height=args.height, visible=visible)
        elif args.command == "stop":
            stop(layout, grace_sec=0.0 if args.force else 10.0)
    except InstanceError as error:
        safe_print(f"error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
