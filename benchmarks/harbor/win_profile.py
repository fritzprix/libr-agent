"""Windows profile redirect and real-profile fingerprint helpers (#3114).

The isolated bench instance redirects ``USERPROFILE`` / ``HOME`` into the run
dir and creates ``AppData\\Roaming`` / ``AppData\\Local`` underneath so the
host LibrAgent trees stay untouched. Smoke tests fingerprint the
*unredirected* profile before and after a start/stop cycle.
"""

from __future__ import annotations

import os
from collections.abc import Mapping
from pathlib import Path

APP_IDENTIFIER = "com.fritzprix.libragent"


def windows_user_profile(run_dir: Path) -> Path:
    """Redirected ``USERPROFILE``/``HOME`` for a Windows bench instance (#3114)."""
    return run_dir / "user-profile"


def ensure_windows_profile_dirs(run_dir: Path) -> tuple[Path, Path]:
    """Create ``AppData\\Roaming`` and ``AppData\\Local`` under the redirected profile."""
    profile = windows_user_profile(run_dir)
    roaming = profile / "AppData" / "Roaming"
    local = profile / "AppData" / "Local"
    roaming.mkdir(parents=True, exist_ok=True)
    local.mkdir(parents=True, exist_ok=True)
    return roaming, local


def dir_fingerprint(target: Path) -> tuple[int, int, int]:
    """``(files, total_bytes, newest_mtime_ns)`` of ``target``; ``(0, 0, 0)`` when absent.

    A write to an existing file changes ``total_bytes`` and/or ``newest_mtime_ns``.
    A rename or log rotation changes ``files`` and usually bytes/mtime as well.
    Comparing the full triple therefore catches those mutations; comparing only
    ``files`` would miss in-place writes and same-count renames.
    """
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


def real_profile_libragent_fingerprint(
    env: Mapping[str, str] | None = None,
) -> dict[str, tuple[int, int, int]]:
    """Fingerprint LibrAgent dirs under the *unredirected* user profile.

    Resolves paths from ``env`` (or ``os.environ``) **before** any instance
    ``USERPROFILE``/``HOME`` redirect: ``~/.libragent``,
    ``%APPDATA%\\com.fritzprix.libragent``, and
    ``%LOCALAPPDATA%\\com.fritzprix.libragent``. Smoke tests compare the
    returned dict before and after a start/stop cycle (#3114).

    On a disposable/CI profile with no live host LibrAgent app, a full-triple
    equality check detects launcher writes, renames, and log rotation in any of
    the three trees. On a developer machine the host app may churn Roaming/Local
    independently; attribute a mismatch to the launcher only when the profile is
    disposable (or the host app is stopped).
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
        "dot_libragent": dir_fingerprint(home / ".libragent"),
        "roaming": dir_fingerprint(appdata / APP_IDENTIFIER),
        "local": dir_fingerprint(local / APP_IDENTIFIER),
    }
