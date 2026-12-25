import json
from pathlib import Path

import pytest

from mzpy.manifest import (
    ManifestError,
    build_manifest,
    find_manifest,
    manifest_json,
    read_manifest,
    sha256_bytes,
    sha256_file,
    verify_manifest,
    write_manifest,
)


def _sample_manifest(tmp_path: Path) -> Path:
    (tmp_path / "mod.so").write_bytes(b"\x7fELF-payload")
    (tmp_path / "data.txt").write_bytes(b"hello")
    manifest = build_manifest(
        package_name="pkg",
        pymz_version="0.2.0",
        mode="native",
        target_name="linux-aarch64",
        target_triple="aarch64-linux-gnu",
        optimization="2",
        modules=[{
            "module": "pkg.mod",
            "source": "pkg/mod.py",
            "source_sha256": sha256_bytes(b"source"),
            "artifact": "mod.so",
            "artifact_sha256": sha256_file(tmp_path / "mod.so"),
            "imports": [],
            "external": {},
            "is_package": False,
        }],
        dependencies={"pkg.mod": []},
        external={"math": "stdlib"},
        data_files=[{"path": "data.txt", "sha256": sha256_file(tmp_path / "data.txt")}],
        cycles=[],
        compiler={"command": "c++", "toolchain": "native"},
    )
    return write_manifest(manifest, tmp_path / "manifest.json")


def test_manifest_is_deterministic() -> None:
    def make() -> str:
        manifest = build_manifest(
            package_name="p", pymz_version="0.2.0", mode="native",
            target_name="linux-aarch64", target_triple="aarch64-linux-gnu",
            optimization="3",
            modules=[{"module": "p.m", "source": "p/m.py", "source_sha256": "x",
                      "artifact": "p/m.so", "artifact_sha256": "y", "imports": [],
                      "external": {}, "is_package": False}],
            dependencies={"p.m": []}, external={}, data_files=[],
            cycles=[["a", "b", "a"]],
        )
        return manifest_json(manifest)

    assert make() == make()


def test_manifest_json_is_sorted_and_stable() -> None:
    manifest_a = build_manifest(
        package_name="p", pymz_version="0.2.0", mode="native",
        target_name="linux-aarch64", target_triple="aarch64-linux-gnu",
        optimization="s",
        modules=[
            {"module": "p.b", "source": "b.py", "source_sha256": "1",
             "artifact": "b.so", "artifact_sha256": "2", "imports": ["p.a"],
             "external": {}, "is_package": False},
            {"module": "p.a", "source": "a.py", "source_sha256": "3",
             "artifact": "a.so", "artifact_sha256": "4", "imports": [],
             "external": {}, "is_package": True},
        ],
        dependencies={"p.a": [], "p.b": ["p.a"]}, external={}, data_files=[],
    )
    data = json.loads(manifest_json(manifest_a))
    assert [entry["module"] for entry in data["modules"]] == ["p.a", "p.b"]


def test_verify_clean_manifest(tmp_path: Path) -> None:
    manifest_path = _sample_manifest(tmp_path)
    assert verify_manifest(manifest_path) == []


def test_verify_detects_checksum_tampering(tmp_path: Path) -> None:
    manifest_path = _sample_manifest(tmp_path)
    (tmp_path / "mod.so").write_bytes(b"\x7fELF-tampered")
    errors = verify_manifest(manifest_path)
    assert any("checksum mismatch" in error for error in errors)


def test_verify_detects_missing_artifacts(tmp_path: Path) -> None:
    manifest_path = _sample_manifest(tmp_path)
    (tmp_path / "mod.so").unlink()
    errors = verify_manifest(manifest_path)
    assert any("missing artifact" in error for error in errors)


def test_verify_detects_missing_data_file(tmp_path: Path) -> None:
    manifest_path = _sample_manifest(tmp_path)
    (tmp_path / "data.txt").unlink()
    errors = verify_manifest(manifest_path)
    assert any("missing data file" in error for error in errors)


def test_read_manifest_rejects_foreign_json(tmp_path: Path) -> None:
    other = tmp_path / "other.json"
    other.write_text(json.dumps({"hello": "world"}), encoding="utf-8")
    with pytest.raises(ManifestError, match="not a Pymz build manifest"):
        read_manifest(other)


def test_read_manifest_rejects_invalid_json(tmp_path: Path) -> None:
    bad = tmp_path / "bad.json"
    bad.write_text("{not json", encoding="utf-8")
    with pytest.raises(ManifestError):
        read_manifest(bad)


def test_find_manifest_from_directory(tmp_path: Path) -> None:
    manifest_path = _sample_manifest(tmp_path)
    assert find_manifest(tmp_path) == manifest_path
    assert find_manifest(manifest_path) == manifest_path


def test_find_manifest_missing(tmp_path: Path) -> None:
    with pytest.raises(ManifestError, match="No manifest.json"):
        find_manifest(tmp_path)
