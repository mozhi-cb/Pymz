"""Reproducible build manifests with SHA-256 integrity records.

Every build writes a deterministic ``manifest.json`` next to its output
tree: sorted keys, sorted lists, no timestamps, no absolute host paths.
Two builds of the same sources with the same configuration produce
byte-identical manifests, which is the basis for reproducible builds and
for ``mzpy verify``.
"""

from __future__ import annotations

import hashlib
import json
from pathlib import Path

MANIFEST_SCHEMA = "pymz-build-manifest/1"
MANIFEST_FILENAME = "manifest.json"


class ManifestError(ValueError):
    """Raised for unreadable, invalid, or tampered manifests."""


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def build_manifest(
    *,
    package_name: str,
    pymz_version: str,
    mode: str,
    target_name: str,
    target_triple: str,
    optimization: str,
    modules: list[dict[str, object]],
    dependencies: dict[str, list[str]],
    external: dict[str, str],
    data_files: list[dict[str, str]],
    cycles: list[list[str]] | None = None,
    compiler: dict[str, object] | None = None,
) -> dict[str, object]:
    """Assemble a manifest dictionary with deterministic ordering."""
    return {
        "schema": MANIFEST_SCHEMA,
        "pymz_version": pymz_version,
        "package": {
            "name": package_name,
            "module_count": len(modules),
            "data_file_count": len(data_files),
        },
        "mode": mode,
        "target": {
            "name": target_name,
            "triple": target_triple,
        },
        "optimization": optimization,
        "compiler": compiler or {},
        "modules": sorted(modules, key=lambda item: str(item["module"])),
        "dependencies": {name: sorted(deps) for name, deps in sorted(dependencies.items())},
        "external": dict(sorted(external.items())),
        "data_files": sorted(data_files, key=lambda item: item["path"]),
        "cycles": sorted(cycles or []),
    }


def manifest_json(manifest: dict[str, object]) -> str:
    """Serialize a manifest deterministically."""
    return json.dumps(manifest, indent=2, sort_keys=True) + "\n"


def write_manifest(manifest: dict[str, object], path: Path) -> Path:
    path.write_text(manifest_json(manifest), encoding="utf-8")
    return path


def read_manifest(path: Path) -> dict[str, object]:
    """Load and structurally validate a manifest."""
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise ManifestError(f"Cannot read manifest {path}: {exc}") from exc
    if not isinstance(data, dict) or data.get("schema") != MANIFEST_SCHEMA:
        raise ManifestError(
            f"{path}: not a Pymz build manifest (expected schema {MANIFEST_SCHEMA})"
        )
    for key in ("package", "mode", "target", "modules", "dependencies", "data_files"):
        if key not in data:
            raise ManifestError(f"{path}: manifest is missing required key {key!r}")
    return data


def find_manifest(path: Path) -> Path:
    """Locate manifest.json for a build output directory or file path."""
    candidates = []
    if path.is_file():
        candidates = [path, path.parent / MANIFEST_FILENAME]
    elif path.is_dir():
        candidates = [path / MANIFEST_FILENAME, path / "dist" / MANIFEST_FILENAME]
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    raise ManifestError(
        f"No {MANIFEST_FILENAME} found for {path} "
        f"(expected a Pymz build output directory)"
    )


def verify_manifest(manifest_path: Path) -> list[str]:
    """Re-verify every recorded SHA-256 checksum; returns error strings."""
    manifest = read_manifest(manifest_path)
    base = manifest_path.parent
    errors: list[str] = []
    for entry in manifest["modules"]:
        artifact = base / str(entry["artifact"])
        if not artifact.is_file():
            errors.append(f"missing artifact {entry['artifact']}")
            continue
        actual = sha256_file(artifact)
        if actual != entry.get("artifact_sha256"):
            errors.append(f"checksum mismatch for {entry['artifact']}")
    for entry in manifest["data_files"]:
        artifact = base / str(entry["path"])
        if not artifact.is_file():
            errors.append(f"missing data file {entry['path']}")
            continue
        actual = sha256_file(artifact)
        if actual != entry.get("sha256"):
            errors.append(f"checksum mismatch for {entry['path']}")
    return errors
