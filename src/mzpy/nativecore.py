"""Native core integration: build and drive the C++20 ``mzxpack`` binary.

The native binary implements the performance-critical binary stages
(container pack/verify, hashing, ELF validation) with a stable argv
protocol. It is compiled on demand from ``native/mzxpack.cpp`` with
whatever C++ compiler is available and cached content-addressed by the
source hash; when no compiler exists every call falls back to the
equivalent pure-Python implementation, so behavior is identical either
way — only speed differs.
"""

from __future__ import annotations

import hashlib
import shutil
import subprocess
from pathlib import Path

#: Source location relative to this file (editable/source checkout).
#: The core was split from a single translation unit into core + CLI;
#: both files compile together into the mzxpack binary (the argv
#: protocol and output are unchanged). Wheel installs without native/
#: gracefully fall back to the Python implementation; see
#: ensure_mzxpack().
SOURCE = Path(__file__).resolve().parents[2] / "native" / "mzxpack.cpp"
CORE_SOURCE = Path(__file__).resolve().parents[2] / "native" / "src" / "mzxpack_core.cpp"
INCLUDE_DIR = Path(__file__).resolve().parents[2] / "native" / "include"

#: Compilers tried in order; the first one that builds the tool wins.
COMPILER_CANDIDATES = ("c++", "g++", "clang++")

BUILD_TIMEOUT = 120


class NativeCoreError(RuntimeError):
    """Raised when the native tool fails after being selected."""


def _native_dir() -> Path:
    import os

    base = os.environ.get("MZPY_NATIVE_DIR")
    if base:
        return Path(base)
    cache = os.environ.get("XDG_CACHE_HOME") or str(Path.home() / ".cache")
    return Path(cache) / "pymz" / "native"


def _source_digest() -> str:
    digest = hashlib.sha256()
    digest.update(SOURCE.read_bytes())
    if CORE_SOURCE.is_file():
        digest.update(CORE_SOURCE.read_bytes())
    return digest.hexdigest()


def _find_compiler() -> str | None:
    import os

    override = os.environ.get("MZPY_CXX")
    if override:
        return override if shutil.which(override) else None
    for candidate in COMPILER_CANDIDATES:
        if shutil.which(candidate):
            return candidate
    return None


def ensure_mzxpack(*, force: bool = False) -> Path | None:
    """Locate or build mzxpack; None when no native toolchain exists."""
    if not SOURCE.is_file():
        return None
    compiler = _find_compiler()
    if compiler is None:
        return None
    native_dir = _native_dir()
    native_dir.mkdir(parents=True, exist_ok=True)
    binary = native_dir / "mzxpack"
    stamp = native_dir / "mzxpack.src-sha256"
    digest = _source_digest()
    if (
        not force
        and binary.is_file()
        and stamp.is_file()
        and stamp.read_text(encoding="utf-8").strip() == digest
    ):
        return binary
    command = [
        compiler, "-std=c++20", "-O2", "-I", str(INCLUDE_DIR),
        str(CORE_SOURCE), str(SOURCE), "-o", str(binary),
    ]
    try:
        subprocess.run(command, check=True, timeout=BUILD_TIMEOUT,
                       stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    except (subprocess.SubprocessError, OSError):
        return None
    stamp.write_text(digest + "\n", encoding="utf-8")
    return binary


def _run(binary: Path, args: list[str]) -> subprocess.CompletedProcess:
    return subprocess.run(
        [str(binary), *args], capture_output=True, text=True, timeout=300,
        check=False,
    )


def native_hash(path: Path) -> str | None:
    """SHA-256 hex of a file via the native core, or None (caller falls back)."""
    binary = ensure_mzxpack()
    if binary is None:
        return None
    result = _run(binary, ["hash", str(path)])
    if result.returncode == 0:
        return result.stdout.strip()
    return None


def native_verify(path: Path) -> dict | None:
    """Full MZXL verification via the native core; None = use Python path."""
    binary = ensure_mzxpack()
    if binary is None:
        return None
    result = _run(binary, ["verify", str(path)])
    if result.returncode != 0:
        # Verification failures are real results, not fallback signals.
        raise NativeCoreError(result.stderr.strip() or "verification failed")
    fields: dict[str, str] = {}
    for line in result.stdout.splitlines():
        if "=" in line:
            key, value = line.split("=", 1)
            fields[key.strip()] = value.strip()
    return fields


def native_pack(
    out_path: Path,
    *,
    payload: Path,
    name: str,
    version: str,
    module: str,
    platform: str,
    abi: int = 1,
    exports: list[tuple[str, int]] | None = None,
) -> Path | None:
    """Assemble an MZXL container via the native core; None = Python fallback."""
    binary = ensure_mzxpack()
    if binary is None:
        return None
    args = [
        "pack", str(payload), str(out_path),
        f"name={name}", f"version={version}", f"module={module}",
        f"platform={platform}", f"abi={abi}",
    ]
    for export_name, arity in exports or ():
        args.append(f"export={export_name}:{arity}")
    result = _run(binary, args)
    if result.returncode != 0:
        raise NativeCoreError(result.stderr.strip() or "pack failed")
    return out_path


def native_elfcheck(path: Path, machine: str) -> bool | None:
    """ET_DYN + machine validation via the native core; None = Python path."""
    binary = ensure_mzxpack()
    if binary is None:
        return None
    result = _run(binary, ["elfcheck", str(path), machine])
    if result.returncode == 2:  # usage error: treat as unavailable
        return None
    return result.returncode == 0


def native_available() -> bool:
    return ensure_mzxpack() is not None


def native_version() -> str | None:
    binary = ensure_mzxpack()
    if binary is None:
        return None
    result = _run(binary, ["version"])
    return result.stdout.strip() if result.returncode == 0 else None
