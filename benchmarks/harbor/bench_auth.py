"""Session API key helpers for Harbor bench instances."""

from __future__ import annotations

import os
import secrets
from collections.abc import Mapping
from pathlib import Path

ENV_KEY_VAR = "LIBRAGENT_SESSION_API_KEY"
ENV_KEY_FILE_VAR = "LIBRAGENT_SESSION_API_KEY_FILE"

_KEY_ALPHABET = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"


class BenchAuthError(RuntimeError):
    """No usable Session API key was supplied, so a key-protected API will return 401."""


def write_private(path: Path, text: str) -> None:
    path.unlink(missing_ok=True)
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as handle:
        handle.write(text)


def issue_api_key(*, api_key_file: Path, api_header_file: Path, app_key_input: Path) -> str:
    """A fresh Session API key for one launch (same format as the app's generated keys).

    The instance requires it on every main-API request; the app never hands it to
    containers. The harness reads its copy through :func:`auth_headers`.
    """
    key = "libr_" + "".join(secrets.choice(_KEY_ALPHABET) for _ in range(43))
    write_private(api_key_file, key)
    write_private(api_header_file, f"Authorization: Bearer {key}\n")
    write_private(app_key_input, key)
    return key


def auth_headers(api_key_file: Path) -> dict[str, str]:
    """``Authorization`` header for the running instance, or none if it has no key."""
    try:
        key = api_key_file.read_text(encoding="utf-8").strip()
    except OSError:
        return {}
    return {"Authorization": f"Bearer {key}"} if key else {}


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
