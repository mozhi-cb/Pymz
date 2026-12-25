from pathlib import Path

import pytest

from mzpy.cache import (
    BuildCache,
    artifact_cache_key,
    cache_root,
    measure_peak_rss_kb,
    resolve_jobs,
)


def _key(tmp_path: Path, **overrides) -> str:
    source = tmp_path / "mod.py"
    if not source.exists():
        source.write_text("x = 1\n", encoding="utf-8")
    params = {
        "source": source,
        "module": "pkg.mod",
        "cython_id": "Cython 3.0.0",
        "compiler_id": "g++ 12",
        "target_triple": "aarch64-linux-gnu",
        "optimization": "2",
        "extra_flags": "",
        "linker": "default",
        "pymz_version": "0.3.0",
    }
    params.update(overrides)
    return artifact_cache_key(**params)


def test_cache_key_is_stable(tmp_path: Path) -> None:
    assert _key(tmp_path) == _key(tmp_path)


def test_cache_key_changes_with_source(tmp_path: Path) -> None:
    first = _key(tmp_path)
    (tmp_path / "mod.py").write_text("x = 2\n", encoding="utf-8")
    assert _key(tmp_path) != first


@pytest.mark.parametrize(
    "field,value",
    [
        ("module", "other.mod"),
        ("cython_id", "Cython 3.1.0"),
        ("compiler_id", "clang 18"),
        ("target_triple", "aarch64-linux-android"),
        ("optimization", "3"),
        ("extra_flags", "-fuse-ld=lld"),
        ("linker", "lld"),
        ("pymz_version", "0.4.0"),
    ],
)
def test_cache_key_changes_with_configuration(
    tmp_path: Path, field: str, value: str
) -> None:
    assert _key(tmp_path) != _key(tmp_path, **{field: value})


def test_cache_put_get_roundtrip(tmp_path: Path) -> None:
    cache = BuildCache(enabled=True, root=tmp_path / "cache")
    artifact = tmp_path / "a.so"
    artifact.write_bytes(b"\x7fELFartifact")
    key = "deadbeef" * 8
    assert cache.get(key) is None
    cache.put(key, artifact)
    cached = cache.get(key)
    assert cached is not None and cached.read_bytes() == b"\x7fELFartifact"
    assert cache.hits == 1 and cache.misses == 1


def test_cache_disabled_always_misses(tmp_path: Path) -> None:
    cache = BuildCache(enabled=False, root=tmp_path / "cache")
    artifact = tmp_path / "a.so"
    artifact.write_bytes(b"data")
    cache.put("k", artifact)
    assert cache.get("k") is None
    assert not (tmp_path / "cache").exists()


def test_cache_clear_and_stats(tmp_path: Path) -> None:
    cache = BuildCache(enabled=True, root=tmp_path / "cache")
    for index in range(3):
        artifact = tmp_path / f"a{index}.so"
        artifact.write_bytes(b"data")
        cache.put(f"key{index}", artifact)
    stats = cache.stats()
    assert stats.entries == 3
    assert stats.bytes == 12
    assert cache.clear() == 3
    assert cache.stats().entries == 0


def test_cache_root_env_override(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("MZPY_CACHE_DIR", str(tmp_path / "custom"))
    assert cache_root() == tmp_path / "custom"


def test_resolve_jobs_auto_capped() -> None:
    jobs = resolve_jobs("auto")
    assert 1 <= jobs <= 8


def test_resolve_jobs_explicit() -> None:
    assert resolve_jobs(4) == 4
    assert resolve_jobs("3") == 3
    assert resolve_jobs(0) == 1  # clamped
    assert resolve_jobs(None) == resolve_jobs("auto")


def test_resolve_jobs_env_limit(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("MZPY_MAX_JOBS", "2")
    assert resolve_jobs("auto") <= 2


def test_resolve_jobs_invalid() -> None:
    with pytest.raises(ValueError):
        resolve_jobs("lots")


def test_peak_rss_is_positive() -> None:
    assert measure_peak_rss_kb() > 0
