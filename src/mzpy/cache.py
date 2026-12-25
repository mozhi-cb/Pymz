"""Content-addressed build cache and parallel job scheduling.

The cache stores compiled per-module artifacts keyed by a SHA-256 over
everything that can change the output: the module source bytes, the
dotted module name, the Cython version, the compiler identity, the
optimization level and extra flags, the target triple, the linker
selection, and the Pymz version. Any change invalidates the key, so a
hit means the stored artifact is byte-for-byte reproducible for the
current configuration — that is also the incremental-build decision.
"""

from __future__ import annotations

import hashlib
import os
import shutil
from dataclasses import dataclass, field
from pathlib import Path

DEFAULT_CACHE_ROOT = "~/.cache/pymz"


def cache_root() -> Path:
    override = os.environ.get("MZPY_CACHE_DIR")
    if override:
        return Path(override)
    base = os.environ.get("XDG_CACHE_HOME") or DEFAULT_CACHE_ROOT
    return Path(base).expanduser() / "cc"


def artifact_cache_key(
    *,
    source: Path,
    module: str,
    cython_id: str,
    compiler_id: str,
    target_triple: str,
    optimization: str,
    extra_flags: str,
    linker: str,
    pymz_version: str,
) -> str:
    """SHA-256 cache key for one compiled module artifact."""
    digest = hashlib.sha256()
    digest.update(b"pymz-artifact/1\n")
    digest.update(f"module={module}\n".encode())
    digest.update(f"target={target_triple}\n".encode())
    digest.update(f"opt={optimization}\n".encode())
    digest.update(f"flags={extra_flags}\n".encode())
    digest.update(f"linker={linker}\n".encode())
    digest.update(f"pymz={pymz_version}\n".encode())
    digest.update(f"cython={cython_id}\n".encode())
    digest.update(f"compiler={compiler_id}\n".encode())
    digest.update(b"source-sha256=")
    digest.update(hashlib.sha256(source.read_bytes()).digest())
    return digest.hexdigest()


@dataclass
class CacheStats:
    entries: int = 0
    bytes: int = 0
    hits: int = 0
    misses: int = 0
    directory: str = ""

    def as_dict(self) -> dict:
        return {
            "entries": self.entries,
            "bytes": self.bytes,
            "hits": self.hits,
            "misses": self.misses,
            "directory": self.directory,
        }


@dataclass
class BuildCache:
    """Per-module compiled-artifact cache with usage accounting."""

    enabled: bool = True
    root: Path = field(default_factory=cache_root)
    hits: int = 0
    misses: int = 0

    def __post_init__(self) -> None:
        if self.enabled:
            self.root.mkdir(parents=True, exist_ok=True)

    def _entry(self, key: str) -> Path:
        return self.root / f"{key}.so"

    def get(self, key: str) -> Path | None:
        """Return a cached artifact path, or None on miss/disabled."""
        if not self.enabled:
            self.misses += 1
            return None
        entry = self._entry(key)
        if entry.is_file():
            self.hits += 1
            return entry
        self.misses += 1
        return None

    def put(self, key: str, artifact: Path) -> None:
        if not self.enabled:
            return
        entry = self._entry(key)
        if entry.resolve() == artifact.resolve():
            return
        shutil.copy2(artifact, entry)

    def stats(self) -> CacheStats:
        entries = 0
        total = 0
        if self.root.is_dir():
            for item in self.root.glob("*.so"):
                if item.is_file():
                    entries += 1
                    total += item.stat().st_size
        return CacheStats(
            entries=entries,
            bytes=total,
            hits=self.hits,
            misses=self.misses,
            directory=str(self.root),
        )

    def clear(self) -> int:
        """Remove all cached artifacts; returns how many were deleted."""
        removed = 0
        if not self.root.is_dir():
            return 0
        for item in self.root.glob("*.so"):
            if item.is_file():
                item.unlink()
                removed += 1
        return removed


def resolve_jobs(spec: str | int | None) -> int:
    """Job count for parallel module compilation.

    ``auto`` (the default) uses the CPU count, capped at 8 to avoid
    resource exhaustion on constrained Android/proot environments where
    os.cpu_count() can report the host's cores.
    """
    if spec is None or spec == "auto":
        cpus = os.cpu_count() or 1
        if os.environ.get("MZPY_MAX_JOBS"):
            try:
                return max(1, min(cpus, int(os.environ["MZPY_MAX_JOBS"])))
            except ValueError:
                pass
        return max(1, min(cpus, 8))
    if isinstance(spec, int):
        return max(1, spec)
    try:
        return max(1, int(spec))
    except ValueError as exc:
        raise ValueError(f"Invalid --jobs value: {spec!r}") from exc


def measure_peak_rss_kb() -> int:
    """Peak RSS of this process and its children, in KiB (Linux)."""
    try:
        import resource

        self_kb = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
        children_kb = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
        return max(self_kb, children_kb)
    except (ImportError, AttributeError):
        return 0
