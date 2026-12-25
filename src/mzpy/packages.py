"""Python package discovery: module inventory with dotted names and data files.

Phase 2 extends the single-module Phase 1 path to complete packages. A
package root directory becomes a set of modules with dotted import names
plus an inventory of package data files. Source files are parsed with the
AST analyzer and are never imported or executed.
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from pathlib import Path

from .analyzer import ModuleReport, analyze_file

#: Directory names never scanned for modules or package data.
EXCLUDED_DIRS = frozenset({
    ".git", ".hg", ".svn", "__pycache__", "build", "dist",
    ".venv", "venv", ".tox", ".nox", ".mypy_cache", ".pytest_cache",
    ".ruff_cache", ".eggs", "node_modules", ".idea", ".vscode",
})

_IDENTIFIER = re.compile(r"[A-Za-z_][A-Za-z0-9_]*\Z")

INIT_NAME = "__init__"


class PackageError(ValueError):
    """Raised when a source tree cannot be interpreted as a package."""


@dataclass(frozen=True)
class ModuleInfo:
    """One discovered Python module inside a package."""

    path: Path
    relpath: str  # POSIX path relative to the package root's parent
    module: str  # dotted import name, e.g. "mypackage.math.fast"
    is_package: bool  # True for a package __init__.py
    name_valid: bool  # every dotted component is a Python identifier
    report: ModuleReport


@dataclass(frozen=True)
class DataFileInfo:
    """One non-Python resource file shipped with the package."""

    path: Path
    relpath: str  # POSIX path relative to the package root


@dataclass(frozen=True)
class Package:
    """A discovered source package: modules, data files, and metadata."""

    root: Path  # package root directory, or the single .py file
    name: str  # import name of the root ("" when not determinable)
    modules: tuple[ModuleInfo, ...]
    data_files: tuple[DataFileInfo, ...]
    has_root_init: bool  # root directory contains __init__.py

    @property
    def module_names(self) -> frozenset[str]:
        return frozenset(info.module for info in self.modules)

    @property
    def namespace_packages(self) -> frozenset[str]:
        """Importable package prefixes without an __init__.py module.

        Every proper prefix of a discovered module name is importable at
        runtime (regular or namespace package), even when no __init__.py
        exists, so import resolution treats them as known targets.
        """
        prefixes: set[str] = set()
        for info in self.modules:
            parts = info.module.split(".")
            prefixes.update(".".join(parts[:i]) for i in range(1, len(parts)))
        return frozenset(prefixes - self.module_names)

    @property
    def invalid_names(self) -> tuple[ModuleInfo, ...]:
        return tuple(info for info in self.modules if not info.name_valid)


def _module_dotted_name(parts: list[str], is_init: bool) -> tuple[str, bool]:
    """Dotted import name for a file path relative to the package root."""
    if is_init:
        parts = parts[:-1]
    return ".".join(parts), is_init


def _valid_components(dotted: str) -> bool:
    return bool(dotted) and all(_IDENTIFIER.match(part) for part in dotted.split("."))


def _iter_source_files(root: Path):
    """Yield (relative_posix_path, absolute_path) for package content."""
    for item in sorted(root.rglob("*")):
        if not item.is_file():
            continue
        rel = item.relative_to(root)
        if any(part in EXCLUDED_DIRS for part in rel.parts):
            continue
        if any(part.startswith(".") for part in rel.parts[:-1]):
            continue
        yield rel.as_posix(), item


def _discover_directory(root: Path) -> Package:
    name = root.name
    has_root_init = (root / f"{INIT_NAME}.py").is_file()

    modules: list[ModuleInfo] = []
    data_files: list[DataFileInfo] = []
    seen_names: dict[str, str] = {}

    root_valid = bool(_IDENTIFIER.match(name))
    for relpath, path in _iter_source_files(root):
        rel = Path(relpath)
        if path.suffix == ".py":
            parts = [name, *rel.parts[:-1], rel.stem]
            dotted, is_init = _module_dotted_name(parts, rel.stem == INIT_NAME)
            report = analyze_file(path)
            modules.append(ModuleInfo(
                path=path,
                relpath=f"{name}/{relpath}",
                module=dotted,
                is_package=is_init,
                name_valid=root_valid and _valid_components(dotted),
                report=report,
            ))
        elif not rel.name.startswith("."):
            data_files.append(DataFileInfo(path=path, relpath=relpath))

    modules.sort(key=lambda info: info.module)
    for info in modules:
        clash = seen_names.get(info.module)
        if clash:
            raise PackageError(
                f"Module name {info.module!r} is defined by both "
                f"{clash} and {info.relpath}; rename one of them."
            )
        seen_names[info.module] = info.relpath

    if not modules:
        raise PackageError(f"No Python modules found under {root}.")

    return Package(
        root=root,
        name=name if root_valid else "",
        modules=tuple(modules),
        data_files=tuple(data_files),
        has_root_init=has_root_init,
    )


def _discover_file(path: Path) -> Package:
    report = analyze_file(path)
    module = ModuleInfo(
        path=path,
        relpath=path.name,
        module=path.stem,
        is_package=False,
        name_valid=bool(_IDENTIFIER.match(path.stem)),
        report=report,
    )
    return Package(
        root=path,
        name=path.stem if module.name_valid else "",
        modules=(module,),
        data_files=(),
        has_root_init=False,
    )


def discover(path: Path) -> Package:
    """Discover the package rooted at *path* (directory or single .py file).

    Raises FileNotFoundError when *path* does not exist and PackageError
    for structural problems such as duplicate module names.
    """
    if not path.exists():
        raise FileNotFoundError(path)
    if path.is_dir():
        return _discover_directory(path)
    if path.is_file():
        if path.suffix != ".py":
            raise PackageError(f"Not a Python source file: {path}")
        return _discover_file(path)
    raise PackageError(f"Unsupported source path type: {path}")
