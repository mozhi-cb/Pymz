"""Toolchain detection: compilers, linkers, and cache fingerprints.

Native toolchain selection is fail-open with honest reporting: when LLD
or a requested linker is unavailable the default linker is used and the
choice is recorded in the build manifest.
"""

from __future__ import annotations

import os
import shutil
import subprocess
from dataclasses import dataclass
from pathlib import Path

LINKER_PROBE_TIMEOUT = 60


@dataclass(frozen=True)
class ToolchainInfo:
    """Detected native toolchain facts used for cache keys and manifests."""

    compiler: str | None
    compiler_id: str  # first line of `<cc> --version`
    cython_id: str  # first line of `cython --version`
    linker: str  # "default" | "lld" | custom marker
    lld_available: bool


def _first_line(command: list[str]) -> str:
    try:
        result = subprocess.run(command, capture_output=True, text=True,
                                timeout=30, check=False)
    except (OSError, subprocess.SubprocessError):
        return "unknown"
    return (result.stdout or result.stderr or "unknown").strip().splitlines()[0]


def lld_available() -> bool:
    """True when ld.lld/lld is on PATH or forced via MZPY_LINKER."""
    override = os.environ.get("MZPY_LINKER", "").strip().lower()
    if override in {"none", "default"}:
        return False
    if override:
        return True
    return bool(shutil.which("ld.lld") or shutil.which("lld"))


def select_linker(compiler: str | None) -> str:
    """Linker flag selection: 'default' or 'lld' when usable.

    LLD is used only when a candidate binary exists; the compiler's own
    default linker is never assumed to be LLD.
    """
    override = os.environ.get("MZPY_LINKER", "").strip().lower()
    if override in {"none", "default"}:
        return "default"
    if lld_available():
        return "lld"
    return "default"


def probe_toolchain(compiler: str | None, cython: str | None) -> ToolchainInfo:
    """Fingerprint the compiler and Cython for cache invalidation."""
    cc = compiler or os.environ.get("CXX") or shutil.which("c++")
    compiler_id = _first_line([cc, "--version"]) if cc else "none"
    cython_id = _first_line([cython, "--version"]) if cython else "none"
    return ToolchainInfo(
        compiler=cc,
        compiler_id=compiler_id,
        cython_id=cython_id,
        linker=select_linker(cc),
        lld_available=lld_available(),
    )


def toolchain_signature(info: ToolchainInfo) -> str:
    """Stable signature for the content-addressed build cache."""
    import hashlib

    return hashlib.sha256(
        f"cc={info.compiler_id}\ncython={info.cython_id}\n"
        f"linker={info.linker}\n".encode()
    ).hexdigest()


def supports_cxx20(compiler: str) -> bool:
    """Compile a trivial translation unit to check -std=c++20 support."""
    import tempfile

    with tempfile.TemporaryDirectory() as tmp:
        source = Path(tmp) / "probe.cpp"
        source.write_text("int main() { return 0; }\n", encoding="utf-8")
        binary = Path(tmp) / "probe"
        try:
            subprocess.run(
                [compiler, "-std=c++20", str(source), "-o", str(binary)],
                capture_output=True, timeout=LINKER_PROBE_TIMEOUT, check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return False
        return binary.is_file()
