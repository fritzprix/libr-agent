#!/usr/bin/env python3
"""Package TinyASR language packs for the `voice-models-v1` GitHub release (#3890).

Source: https://huggingface.co/TelegramMessenger/TinyASR (Apache-2.0, ungated).
The app downloads PLAIN `.tzf` files (gunzipped, not `.tzf.gz`) from the GitHub
release, verifies SHA-256, and installs them under
`<appData>/models/tinyasr/<lang>/model.tzf` plus the shared
`silero_vad.onnx` helper at the tinyasr root (see
`src-tauri/src/voice/model_manager.rs`).

Usage:
  python3 scripts/voice/package_tinyasr_packs.py build    # fetch from HF, gunzip, hash, write dist/manifest.json
  python3 scripts/voice/package_tinyasr_packs.py upload   # gh release create voice-models-v1 + upload dist/*
  python3 scripts/voice/package_tinyasr_packs.py verify   # re-download from the release, check SHA-256 vs manifest

`build` is idempotent (re-running overwrites dist/). `upload` requires an
authenticated `gh` CLI with push access to fritzprix/libr-agent.
"""

from __future__ import annotations

import gzip
import hashlib
import json
import subprocess
import sys
import urllib.request
from pathlib import Path

REPO = "fritzprix/libr-agent"
RELEASE_TAG = "voice-models-v1"  # keep in sync with model_manager::RELEASE_TAG
HF_REPO = "TelegramMessenger/TinyASR"
HF_API = f"https://huggingface.co/api/models/{HF_REPO}"
HF_MODELS_JSON = f"https://huggingface.co/{HF_REPO}/raw/main/models.json"
ASSET_BASE = f"https://github.com/{REPO}/releases/download/{RELEASE_TAG}"
DIST = Path(__file__).resolve().parent.parent.parent / "dist" / "voice-models-v1"

# Pack id -> (HF file name, manifest language codes).
# Language codes are the normalized bases `resolve_pack` matches against
# (case/`-`/`_` insensitive; base-code match allowed, e.g. zh -> zh-Hans).
PACKS: dict[str, tuple[str, list[str]]] = {
    "ko": ("ko.tzf.gz", ["ko"]),
    "en": ("en.tzf.gz", ["en"]),
    "ja": ("ja.tzf.gz", ["ja"]),
    "zh": ("zh.tzf.gz", ["zh-Hans", "zh-Hant"]),
    "fr-de": ("fr-de.tzf.gz", ["fr", "de"]),
    "en-es-it-pt": ("en-es-it-pt.tzf.gz", ["es", "it", "pt"]),
}
HELPER = ("silero_vad.onnx.gz", "silero_vad.onnx")


def http_get(url: str) -> bytes:
    req = urllib.request.Request(url, headers={"User-Agent": "LibrAgent-voice-packager"})
    with urllib.request.urlopen(req, timeout=120) as resp:
        return resp.read()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def hf_revision() -> str:
    """Resolved commit sha of the HF repo main branch (recorded in the manifest)."""
    info = json.loads(http_get(HF_API))
    return info.get("sha", "main")


def hf_versions() -> dict[str, int]:
    """HF models.json: file name -> model file version (10/11/...)."""
    entries = json.loads(http_get(HF_MODELS_JSON))
    versions: dict[str, int] = {}
    for entry in entries:
        url = entry.get("model", "")
        name = url.rsplit("/", 1)[-1]
        versions[name] = int(entry.get("version", 10))
    return versions


def build() -> None:
    DIST.mkdir(parents=True, exist_ok=True)
    revision = hf_revision()
    versions = hf_versions()
    print(f"HF revision: {revision}")

    packs = []
    for pack_id, (hf_name, languages) in PACKS.items():
        out_name = hf_name[: -len(".gz")]  # ko.tzf.gz -> ko.tzf
        gz_path = DIST / hf_name
        out_path = DIST / out_name
        print(f"downloading {hf_name} ...", flush=True)
        gz_path.write_bytes(http_get(f"https://huggingface.co/{HF_REPO}/resolve/main/models/{hf_name}"))
        out_path.write_bytes(gzip.decompress(gz_path.read_bytes()))
        gz_path.unlink()  # the release hosts plain files only
        packs.append(
            {
                "id": pack_id,
                "languages": languages,
                "version": versions.get(hf_name, 10),
                "fileName": out_name,
                "bytes": out_path.stat().st_size,
                "sha256": sha256_file(out_path),
                "url": f"{ASSET_BASE}/{out_name}",
            }
        )
        print(f"  -> {out_name} {packs[-1]['bytes']} bytes sha256={packs[-1]['sha256'][:12]}…")

    hf_helper, helper_name = HELPER
    gz_path = DIST / hf_helper
    out_path = DIST / helper_name
    print(f"downloading {hf_helper} ...", flush=True)
    gz_path.write_bytes(http_get(f"https://huggingface.co/{HF_REPO}/resolve/main/models/{hf_helper}"))
    out_path.write_bytes(gzip.decompress(gz_path.read_bytes()))
    gz_path.unlink()
    helper = {
        "id": "silero-vad",
        "fileName": helper_name,
        "bytes": out_path.stat().st_size,
        "sha256": sha256_file(out_path),
        "url": f"{ASSET_BASE}/{helper_name}",
        "version": versions.get(hf_helper, 10),
    }
    print(f"  -> {helper_name} {helper['bytes']} bytes sha256={helper['sha256'][:12]}…")

    manifest = {
        "schemaVersion": 1,
        # Metadata only (not validated at runtime); bump when the tinyasr
        # model file format changes.
        "tinyasrLibraryVersion": 1,
        "source": {"repo": HF_REPO, "revision": revision, "license": "apache-2.0"},
        "helper": helper,
        "packs": packs,
    }
    manifest_path = DIST / "manifest.json"
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n")
    total_mb = sum(p["bytes"] for p in packs) / 1e6 + helper["bytes"] / 1e6
    print(f"wrote {manifest_path} ({len(packs)} packs + helper, {total_mb:.1f} MB total)")


def run(cmd: list[str]) -> None:
    print("+", " ".join(cmd), flush=True)
    subprocess.run(cmd, check=True)


def upload() -> None:
    manifest = json.loads((DIST / "manifest.json").read_text())
    assets = ["manifest.json", manifest["helper"]["fileName"]] + [
        p["fileName"] for p in manifest["packs"]
    ]
    missing = [a for a in assets if not (DIST / a).exists()]
    if missing:
        sys.exit(f"missing dist files (run `build` first): {missing}")

    # Create the release once; `gh release create` fails when it exists.
    note = (
        "TinyASR speech language packs for LibrAgent voice conversation (#3890).\n\n"
        f"Source: https://huggingface.co/{HF_REPO} (Apache-2.0), revision "
        f"`{manifest['source']['revision']}`.\n"
        "Files are plain (gunzipped) models verified by SHA-256 against manifest.json."
    )
    proc = subprocess.run(
        ["gh", "release", "view", RELEASE_TAG, "--repo", REPO, "--json", "tagName"],
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        run(["gh", "release", "create", RELEASE_TAG, "--repo", REPO, "--title", RELEASE_TAG, "--notes", note])
    else:
        print(f"release {RELEASE_TAG} already exists; uploading assets")
    # `gh release upload` takes explicit file paths (a directory is rejected).
    run(
        [
            "gh",
            "release",
            "upload",
            RELEASE_TAG,
            "--repo",
            REPO,
            *[str(DIST / name) for name in assets],
            "--clobber",
        ]
    )
    print("upload done")


def verify() -> None:
    """Acceptance check: re-download every asset from the release and compare
    SHA-256 + size against the published manifest."""
    manifest = json.loads(http_get(f"{ASSET_BASE}/manifest.json"))
    items = [manifest["helper"]] + manifest["packs"]
    failures = []
    for item in items:
        name = item["fileName"]
        print(f"verifying {name} ({item['bytes']} bytes) ...", flush=True)
        data = http_get(item["url"])
        actual = hashlib.sha256(data).hexdigest()
        if len(data) != item["bytes"] or actual != item["sha256"]:
            failures.append(f"{name}: got {len(data)} bytes sha256={actual[:12]}…")
            print(f"  FAIL {name}")
        else:
            print(f"  ok {name}")
    if failures:
        sys.exit("verify FAILED:\n" + "\n".join(failures))
    print(f"verify OK: {len(items)} assets match the manifest")


def main() -> None:
    if len(sys.argv) != 2 or sys.argv[1] not in {"build", "upload", "verify"}:
        sys.exit(__doc__)
    {"build": build, "upload": upload, "verify": verify}[sys.argv[1]]()


if __name__ == "__main__":
    main()