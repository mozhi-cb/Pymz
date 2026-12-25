"""Cython-to-C++ native extension backend.

Phase 1 builds one top-level module per call (:func:`build_extension`).
Phase 2 factors the per-module mechanics — Cython translation with an
explicit dotted module name and C++ compilation into a shared library —
into :func:`cythonize_module` and :func:`compile_shared`, which the
package builder composes for multi-module packages. The public Phase 1
entry point is preserved unchanged.
"""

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


def find_cython() -> str:
    """Locate the Cython compiler executable or fail closed."""
    cython = shutil.which("cython")
    if not cython:
        raise BuildError("Cython missing. Install with: python -m pip install Cython")
    return cython


def resolve_python_include(python_include: Path | None) -> Path:
    """Target CPython include directory, never guessed for cross builds."""
    include_dir = python_include or Path(sysconfig.get_paths()["include"])
    if not include_dir.is_dir():
        raise BuildError(f"Python include directory does not exist: {include_dir}")
    return include_dir


def check_toolchain(
    target_name: str,
    compiler: str | None,
    python_include: Path | None,
    sysroot: Path | None,
) -> bool:
    """Validate the toolchain for *target_name*; returns True when native.

    Cross compilation requires an explicit compiler and target Python
    include directory; Android always requires compiler, include dir, and
    an Android sysroot. Host headers are never silently reused.
    """
    target = get_target(target_name)
    native = host_matches(target)
    if not native and not (compiler and python_include):
        raise BuildError("Cross compilation requires --cc and target --python-include.")
    if target_name == "android-arm64" and not (compiler and python_include and sysroot):
        raise BuildError("Android requires --cc, --python-include, and --sysroot.")
    return native


def cythonize_module(
    source: Path,
    output: Path,
    module_name: str,
    *,
    cplus: bool = True,
) -> Path:
    """Translate one Python module to C++ with an explicit module name.

    ``module_name`` is the dotted import name; Cython derives the
    ``PyInit_*`` symbol from its final component.
    """
    if source.suffix != ".py" or not source.is_file():
        raise BuildError(f"Not a Python source file: {source}")
    output.parent.mkdir(parents=True, exist_ok=True)
    cython = find_cython()
    command = [cython, "-3", "--module-name", module_name]
    if cplus:
        command.append("--cplus")
    command.extend(["-o", str(output), str(source)])
    _run(command)
    return output


def compile_shared(
    generated: Path,
    artifact: Path,
    *,
    target_name: str,
    optimization: str = "3",
    compiler: str | None = None,
    target_triple: str | None = None,
    sysroot: Path | None = None,
    python_include: Path | None = None,
    extra_flags: list[str] | None = None,
    debug_info: bool = False,
) -> Path:
    """Compile generated C++ into a shared library for *target_name*.

    ``extra_flags`` carries performance-architecture selections (LLD,
    debug info) so callers control the toolchain without env vars.
    """
    target = get_target(target_name)
    native = host_matches(target)
    if not native and not (compiler and python_include):
        raise BuildError("Cross compilation requires --cc and target --python-include.")
    if target_name == "android-arm64" and not (compiler and python_include and sysroot):
        raise BuildError("Android requires --cc, --python-include, and --sysroot.")

    include_dir = resolve_python_include(python_include)
    artifact.parent.mkdir(parents=True, exist_ok=True)

    cc = compiler or os.environ.get("CXX") or (None if not native else "c++")
    if not cc:
        raise BuildError("No C++ compiler selected; pass --cc.")

    command = [cc, "-shared", "-fPIC", f"-O{optimization}"]
    if debug_info:
        command.append("-g")
    else:
        command.append("-DNDEBUG")
    if target_triple:
        command.append(f"--target={target_triple}")
    if sysroot:
        command.append(f"--sysroot={sysroot}")
    command.extend(extra_flags or ())
    command.extend([f"-I{include_dir}", str(generated), "-o", str(artifact)])
    command.extend(shlex.split(os.environ.get("MZPY_CXXFLAGS", "")))
    _run(command)
    return artifact


def build_extension(source: Path, *, target_name: str, out_dir: Path,
                    compiler: str | None = None, target_triple: str | None = None,
                    sysroot: Path | None = None, python_include: Path | None = None,
                    optimization: int = 3) -> Path:
    """Phase 1 entry point: build one top-level module as an extension."""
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

    include_dir = resolve_python_include(python_include)
    out_dir.mkdir(parents=True, exist_ok=True)
    generated = out_dir / f"{source.stem}.cpp"
    artifact = out_dir / f"{source.stem}{target.shared_suffix}"
    cythonize_module(source, generated, source.stem)
    compile_shared(
        generated, artifact,
        target_name=target_name,
        optimization=str(optimization),
        compiler=compiler,
        target_triple=target_triple,
        sysroot=sysroot,
        python_include=include_dir,
    )
    return artifact
