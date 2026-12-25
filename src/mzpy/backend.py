"""Cython-to-C++ native extension backend; one top-level module per build."""

from __future__ import annotations

import os
import shlex
import shutil
import subprocess
import sysconfig
from pathlib import Path

from .targets import get_target, host_matches


class BuildError(RuntimeError):
    pass


def _run(command: list[str]) -> None:
    try:
        subprocess.run(command, check=True)
    except FileNotFoundError as exc:
        raise BuildError(f"Required tool not found: {command[0]}") from exc
    except subprocess.CalledProcessError as exc:
        raise BuildError(f"Command failed with exit code {exc.returncode}: {command[0]}") from exc


def build_extension(source: Path, *, target_name: str, out_dir: Path,
                    compiler: str | None = None, target_triple: str | None = None,
                    sysroot: Path | None = None, python_include: Path | None = None,
                    optimization: int = 3) -> Path:
    if source.suffix != ".py" or not source.is_file():
        raise BuildError("Phase 1 accepts one existing .py source file.")
    if not 0 <= optimization <= 3:
        raise BuildError("Optimization level must be 0..3.")

    target = get_target(target_name)
    native = host_matches(target)
    if not native and not (compiler and python_include):
        raise BuildError("Cross compilation requires --cc and target --python-include.")
    if target_name == "android-arm64" and not (compiler and python_include and sysroot):
        raise BuildError("Android requires --cc, --python-include, and --sysroot.")

    cython = shutil.which("cython")
    if not cython:
        raise BuildError("Cython missing. Install with: python -m pip install Cython")
    include_dir = python_include or Path(sysconfig.get_paths()["include"])
    if not include_dir.is_dir():
        raise BuildError(f"Python include directory does not exist: {include_dir}")

    out_dir.mkdir(parents=True, exist_ok=True)
    generated = out_dir / f"{source.stem}.cpp"
    artifact = out_dir / f"{source.stem}{target.shared_suffix}"
    _run([cython, "--cplus", "-3", "-o", str(generated), str(source)])

    cc = compiler or os.environ.get("CXX") or ("c++" if native else None)
    if not cc:
        raise BuildError("No C++ compiler selected; pass --cc.")
    command = [cc, "-shared", "-fPIC", f"-O{optimization}", "-DNDEBUG"]
    if target_triple:
        command.append(f"--target={target_triple}")
    if sysroot:
        command.append(f"--sysroot={sysroot}")
    command.extend([f"-I{include_dir}", str(generated), "-o", str(artifact)])
    command.extend(shlex.split(os.environ.get("MZPY_CXXFLAGS", "")))
    _run(command)
    return artifact
