"""Six-stage package build orchestration.

Stages: analyze package -> resolve dependencies -> generate native code ->
compile target binaries -> package the deployment tree -> verify output.
Success is reported only after every stage passes; unsupported modes and
formats fail closed with actionable errors instead of degrading silently.
"""

from __future__ import annotations

import os
import shutil
import sysconfig
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

from . import __version__
from .analyzer import parse_file
from .backend import (
    BuildError,
    check_toolchain,
    compile_shared,
    cythonize_module,
    resolve_python_include,
)
from .elfinfo import validate_artifact
from .features import scan_tree
from .graph import DependencyGraph, build_graph
from .imports import ModuleImports, extract_imports, resolve_package_imports
from .manifest import (
    MANIFEST_FILENAME,
    build_manifest,
    sha256_file,
    verify_manifest,
    write_manifest,
)
from .packages import ModuleInfo, Package, PackageError, discover
from .targets import Target, get_target

STAGE_TOTAL = 6

MODES = ("native", "embedded", "restricted")
FORMATS = ("native", "mzx")
OPT_LEVELS = ("0", "1", "2", "3", "s")

ProgressFn = Callable[[int, int, str], None]
LogFn = Callable[[str], None]


@dataclass(frozen=True)
class BuildOptions:
    """Everything a package build needs; no hidden ambient state."""

    source: Path
    target_name: str
    mode: str = "native"
    fmt: str = "native"
    optimization: str = "3"  # "0".."3" or "s"
    out_dir: Path = Path("dist")
    work_dir: Path = Path("build")
    compiler: str | None = None
    target_triple: str | None = None
    sysroot: Path | None = None
    python_include: Path | None = None


@dataclass(frozen=True)
class BuildResult:
    """Where the verified deployment tree and manifest ended up."""

    out_dir: Path
    package_dir: Path
    manifest_path: Path
    target: Target
    mode: str
    module_count: int
    data_file_count: int
    cycles: tuple[tuple[str, ...], ...]


class _Printer:
    """Stage and detail printer honoring optional CLI callbacks."""

    def __init__(self, progress: ProgressFn | None, log: LogFn | None) -> None:
        self._progress = progress
        self._log = log
        self._stage = 0

    def stage(self, label: str) -> None:
        self._stage += 1
        if self._progress:
            self._progress(self._stage, STAGE_TOTAL, label)

    def log(self, message: str) -> None:
        if self._log:
            self._log(message)


def _python_abi_tag(include_dir: Path | None) -> str:
    """Best-effort CPython ABI tag for the headers actually used."""
    if include_dir is None:
        version = sysconfig.get_config_var("py_version_short") or ""
        return f"cp{version.replace('.', '')}" if version else "unknown"
    name = include_dir.name
    for part in (name, include_dir.parent.name):
        if part.startswith("python") and part[6:].replace(".", "").isdigit():
            return f"cp{part[6:].replace('.', '')}"
    return "unknown"


def _select_compiler(options: BuildOptions, native: bool) -> str | None:
    return options.compiler or os.environ.get("CXX") or ("c++" if native else None)


def _validate_options(options: BuildOptions) -> None:
    if options.mode not in MODES:
        raise BuildError(f"Unknown mode {options.mode!r} (choose from {', '.join(MODES)}).")
    if options.fmt not in FORMATS:
        raise BuildError(
            f"Unknown format {options.fmt!r} (choose from {', '.join(FORMATS)})."
        )
    if options.optimization not in OPT_LEVELS:
        raise BuildError("Optimization level must be one of 0, 1, 2, 3, s.")
    if options.fmt == "mzx":
        raise BuildError(
            "MZX packaging is pending Mozhi integration (Phase 5). The MZXL "
            "container and module ABI specification is confirmed and "
            "documented in docs/MZX_SPEC.md; until the packager is "
            "implemented, use --format native."
        )
    if options.mode == "embedded":
        raise BuildError(
            "Embedded CPython runtime bundling is not implemented yet; "
            "use --mode native (CPython extension) for now."
        )


def _check_layout(source: Path, *dirs: Path) -> None:
    """Fail closed when build dirs would corrupt the source tree."""
    root = source.resolve()
    for directory in dirs:
        resolved = directory.resolve()
        if resolved == root or root in resolved.parents:
            raise BuildError(
                f"Build directory {directory} must not be inside the source "
                f"package {source}."
            )


def _analyze(options: BuildOptions, out: _Printer) -> Package:
    out.stage("Analyzing package")
    try:
        package = discover(options.source)
    except PackageError as exc:
        raise BuildError(str(exc)) from exc
    broken = [info for info in package.modules if not info.report.syntax_valid]
    if broken:
        details = "; ".join(f"{info.relpath}: {info.report.error}" for info in broken)
        raise BuildError(f"Source contains syntax errors: {details}")
    invalid = package.invalid_names
    if invalid or not package.name:
        names = sorted({info.module for info in invalid})
        if not package.name:
            names.insert(0, str(options.source))
        raise BuildError(
            "Package and module names must be importable Python "
            f"identifiers: {', '.join(names)}"
        )
    out.log(
        f"Package {package.name}: {len(package.modules)} module(s), "
        f"{len(package.data_files)} data file(s)"
    )
    return package


def _resolve(
    package: Package, out: _Printer
) -> tuple[dict[str, ModuleImports], DependencyGraph]:
    out.stage("Resolving dependencies")
    refs = {
        info.module: extract_imports(parse_file(info.path))
        for info in package.modules
    }
    roots = frozenset(
        {info.module.split(".")[0] for info in package.modules} | {package.name}
    )
    known = package.module_names | package.namespace_packages
    is_package = {info.module: info.is_package for info in package.modules}
    resolved = resolve_package_imports(refs, known, roots, is_package)
    failures = {
        name: result.errors for name, result in resolved.items() if result.errors
    }
    if failures:
        detail = "; ".join(
            f"{name}: {'; '.join(errors)}" for name, errors in sorted(failures.items())
        )
        raise BuildError(f"Unresolvable imports: {detail}")

    graph = build_graph({name: result.internal for name, result in resolved.items()})
    for cycle in graph.cycles:
        out.log(f"warning: circular dependency: {' -> '.join(cycle)}")
    external: dict[str, str] = {}
    for result in resolved.values():
        external.update(dict(result.external))
    if external:
        out.log(
            "External dependencies: "
            + ", ".join(f"{name} ({scope})" for name, scope in sorted(external.items()))
        )
    return resolved, graph


def _restricted_gate(package: Package) -> None:
    """Mode C: fail closed on anything the restricted subset cannot compile."""
    issues = []
    for info in package.modules:
        issues.extend(scan_tree(parse_file(info.path), info.module))
    if issues:
        sample = "; ".join(
            f"{issue.module}:{issue.line} {issue.message}" for issue in issues[:10]
        )
        more = f" (and {len(issues) - 10} more)" if len(issues) > 10 else ""
        raise BuildError(
            "Restricted native mode does not support these features: "
            f"{sample}{more}"
        )
    raise BuildError(
        "The package fits the planned restricted subset, but the restricted "
        "native code generator is not implemented yet; use --mode native for "
        "a CPython extension build."
    )


def _deployment_relpath(package: Package, relpath: str) -> str:
    """Artifact path inside the deployment root, .py replaced by .so."""
    parts = Path(relpath).parts
    if package.root.is_file():
        return str(Path(*parts).with_suffix(".so"))
    return str(Path(*parts[1:]).with_suffix(".so"))


def _generate(
    options: BuildOptions, package: Package, graph: DependencyGraph, out: _Printer
) -> list[tuple[ModuleInfo, Path, Path]]:
    """Stage 3: Cython translation of every module in dependency order."""
    out.stage("Generating native code")
    by_name = {info.module: info for info in package.modules}
    plan: list[tuple[ModuleInfo, Path, Path]] = []
    for module in graph.order:
        info = by_name[module]
        # Generated C++ mirrors the source tree (package-prefixed) so
        # concurrent builds of different packages cannot collide in the
        # shared work directory.
        generated = options.work_dir / Path(info.relpath).with_suffix(".cpp")
        rel_artifact = _deployment_relpath(package, info.relpath)
        artifact = (
            options.out_dir / rel_artifact
            if package.root.is_file()
            else options.out_dir / package.name / rel_artifact
        )
        out.log(f"cython {info.relpath} -> {module}")
        cythonize_module(info.path, generated, module)
        plan.append((info, generated, artifact))
    return plan


def _compile(
    options: BuildOptions,
    package: Package,
    resolved: dict[str, ModuleImports],
    plan: list[tuple[ModuleInfo, Path, Path]],
    out: _Printer,
) -> tuple[Path, list[dict[str, object]], dict[str, object]]:
    """Stage 4: compile each generated module for the target."""
    out.stage("Compiling target binary")
    native = check_toolchain(
        options.target_name, options.compiler, options.python_include, options.sysroot
    )
    include_dir = resolve_python_include(options.python_include)
    compiler = _select_compiler(options, native)
    if not compiler:
        raise BuildError("No C++ compiler selected; pass --cc.")

    package_dir = (
        options.out_dir if package.root.is_file() else options.out_dir / package.name
    )
    module_entries: list[dict[str, object]] = []
    for info, generated, artifact in plan:
        out.log(f"compile {info.module} -> {artifact}")
        compile_shared(
            generated, artifact,
            target_name=options.target_name,
            optimization=options.optimization,
            compiler=compiler,
            target_triple=options.target_triple,
            sysroot=options.sysroot,
            python_include=include_dir,
        )
        module_entries.append({
            "module": info.module,
            "source": info.relpath,
            "source_sha256": sha256_file(info.path),
            "artifact": artifact.relative_to(options.out_dir).as_posix(),
            "artifact_sha256": sha256_file(artifact),
            "imports": list(resolved[info.module].internal),
            "external": dict(resolved[info.module].external),
            "is_package": info.is_package,
        })

    compiler_meta = {
        "command": compiler,
        "python_include": include_dir.name,
        "python_abi": _python_abi_tag(options.python_include),
        "toolchain": "native" if native else "cross",
    }
    return package_dir, module_entries, compiler_meta


def _package_tree(
    options: BuildOptions,
    package: Package,
    package_dir: Path,
    module_entries: list[dict[str, object]],
    compiler_meta: dict[str, object],
    graph: DependencyGraph,
    resolved: dict[str, ModuleImports],
    out: _Printer,
) -> Path:
    """Stage 5: deployment tree with data files and the build manifest."""
    out.stage("Packaging deployment tree")
    for data_file in package.data_files:
        destination = package_dir / data_file.relpath
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(data_file.path, destination)
        out.log(f"data {data_file.relpath}")
    external: dict[str, str] = {}
    for result in resolved.values():
        external.update(dict(result.external))
    data_entries = [
        {
            # Manifest paths are relative to the manifest's own directory
            # (the build out_dir), matching artifact paths.
            "path": (
                f"{package.name}/{data_file.relpath}"
                if package.root.is_dir() else data_file.relpath
            ),
            "sha256": sha256_file(data_file.path),
        }
        for data_file in package.data_files
    ]
    target = get_target(options.target_name)
    manifest = build_manifest(
        package_name=package.name,
        pymz_version=__version__,
        mode=options.mode,
        target_name=target.name,
        target_triple=target.triple,
        optimization=options.optimization,
        modules=module_entries,
        dependencies={name: list(result.internal) for name, result in resolved.items()},
        external=external,
        data_files=data_entries,
        cycles=[list(cycle) for cycle in graph.cycles],
        compiler=compiler_meta,
    )
    return write_manifest(manifest, options.out_dir / MANIFEST_FILENAME)


def _verify(options: BuildOptions, module_entries: list[dict[str, object]],
            manifest_path: Path, out: _Printer) -> None:
    """Stage 6: checksums and ELF architecture validation, fail closed."""
    out.stage("Verifying output")
    errors = verify_manifest(manifest_path)
    if errors:
        raise BuildError("Output verification failed: " + "; ".join(errors))
    for entry in module_entries:
        artifact = options.out_dir / str(entry["artifact"])
        info = validate_artifact(artifact, options.target_name)
        out.log(f"ELF {entry['artifact']}: {info.machine_name}, shared object")
    out.log("SHA-256 checksums and ELF architecture verified")


def build_package(
    options: BuildOptions,
    progress: ProgressFn | None = None,
    log: LogFn | None = None,
) -> BuildResult:
    """Run the full staged build; raises BuildError on any failure."""
    out = _Printer(progress, log)
    _validate_options(options)
    target = get_target(options.target_name)
    _check_layout(options.source, options.out_dir, options.work_dir)

    package = _analyze(options, out)
    resolved, graph = _resolve(package, out)

    if options.mode == "restricted":
        out.stage("Generating native code")
        _restricted_gate(package)

    plan = _generate(options, package, graph, out)
    package_dir, module_entries, compiler_meta = _compile(
        options, package, resolved, plan, out
    )
    manifest_path = _package_tree(
        options, package, package_dir, module_entries, compiler_meta,
        graph, resolved, out,
    )
    _verify(options, module_entries, manifest_path, out)

    return BuildResult(
        out_dir=options.out_dir,
        package_dir=package_dir,
        manifest_path=manifest_path,
        target=target,
        mode=options.mode,
        module_count=len(module_entries),
        data_file_count=len(package.data_files),
        cycles=tuple(tuple(cycle) for cycle in graph.cycles),
    )
