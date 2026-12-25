"""``pymz convert``/``analyze`` orchestration: PyPI input to verified output.

Pipeline: parse input -> resolve release -> resolve dependencies ->
download + inspect (hash-verified, never executed) -> classify -> build
per mode -> verify -> report. Every stage is honest about what it did
and did not do; pending backends fail closed with a compatibility
report written next to the requested output.
"""

from __future__ import annotations

import json
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path

from . import __version__
from .classify import PackageAssessment, assess_resolution, unsupported_for_mzx
from .elfinfo import validate_artifact
from .manifest import sha256_file
from .mzx import TARGET_PLATFORMS
from .pypi import (
    InputSpec,
    PyPIClient,
    PyPIError,
    Release,
    canonical_name,
    parse_input,
)
from .resolver import Resolution, ResolvedPackage, resolve
from .sdist import extract_sdist, inspect_sdist, is_sdist
from .targets import get_target
from .wheels import (
    WheelError,
    WheelInspection,
    extract_wheel,
    inspect_wheel,
)

PYTHON_VERSION = ".".join(str(part) for part in sys.version_info[:2])


class ConvertError(RuntimeError):
    """Raised for user-facing conversion failures (fail closed)."""


@dataclass
class ConvertOptions:
    input: str
    target_name: str = "linux-aarch64"
    mode: str = "hybrid"  # native | hybrid | portable
    fmt: str = "native"  # native | mzx
    version: str | None = None
    out_dir: Path = Path("dist")
    work_dir: Path = Path("build")
    python_version: str = PYTHON_VERSION
    extras: tuple[str, ...] = ()
    vendor_deps: bool = False
    download_deps: bool = False  # inspect dependency wheels too (heavy)
    compiler: str | None = None
    python_include: Path | None = None
    sysroot: Path | None = None
    cc_flags: str = "3"
    output: Path | None = None  # -o: final artifact or directory path


@dataclass
class AnalysisResult:
    """Everything learned before any build step."""

    spec: InputSpec
    release: Release | None
    resolution: Resolution
    assessments: list[PackageAssessment]
    inspections: dict[str, WheelInspection] = field(default_factory=dict)
    downloaded: dict[str, Path] = field(default_factory=dict)
    total_download_bytes: int = 0
    licenses: dict[str, str | None] = field(default_factory=dict)
    problems: list[str] = field(default_factory=list)

    def native_extension_count(self) -> int:
        return sum(a.native_extension_count for a in self.assessments)

    def unsupported(self) -> list[str]:
        return unsupported_for_mzx(self.assessments)

    def compatibility_report(self, target_name: str, mode: str) -> dict:
        target = get_target(target_name)
        return {
            "schema": "pymz-compatibility/1",
            "pymz_version": __version__,
            "input": self.spec.describe(),
            "package": {
                "name": self.release.name if self.release else self.spec.name,
                "version": self.release.version if self.release else None,
                "python_version_required": (
                    self.release.requires_python if self.release else None
                ),
            },
            "target": {
                "name": target.name,
                "triple": target.triple,
                "mzx_platform": TARGET_PLATFORMS.get(target.name),
            },
            "mode": mode,
            "dependency_count": self.resolution.dependency_count(),
            "packages": [
                {
                    "canonical": a.canonical,
                    "kind": a.kind,
                    "language": a.language,
                    "backend": a.backend,
                    "notes": list(a.notes),
                    "native_extensions": a.native_extension_count,
                    "shared_libraries": a.shared_library_count,
                    "external_dependencies": list(a.external_dependencies),
                    "version": self.resolution.packages[a.canonical].version,
                    "required_by": sorted(
                        set(self.resolution.packages[a.canonical].required_by)
                    ),
                    "license": self.licenses.get(a.canonical),
                }
                for a in self.assessments
            ],
            "unsupported_for_runtime_free_mzx": self.unsupported(),
            "problems": self.resolution.problems + self.problems,
            "unparsed_requirements": self.resolution.unparsed_requirements,
            "mzx_status": "pending",
            "mzx_blockers": [
                (
                    "No CPython-hybrid MZX module backend exists yet "
                    "(Phase 6): MZX library modules must export the MZX ABI "
                    "v1 (mz_module_init / mz_value_free), which CPython "
                    "extension wheels do not."
                ),
                (
                    "The restricted-subset compiler (runtime-free native "
                    "mode) is not implemented; full-Python packages like the "
                    "requested one cannot be translated faithfully today."
                ),
            ],
        }


def analyze(
    options: ConvertOptions,
    client: PyPIClient | None = None,
    log=None,
) -> AnalysisResult:
    """Resolve input, dependencies, and classifications (no build)."""
    client = client or PyPIClient()
    problems: list[str] = []
    spec = parse_input(options.input)
    if options.version:
        if spec.version and spec.version != options.version:
            raise ConvertError(
                f"Conflicting versions: input says {spec.version}, "
                f"--version says {options.version}."
            )
        spec = InputSpec(
            kind=spec.kind, name=spec.name, version=options.version,
            url=spec.url, path=spec.path,
        )

    release: Release | None = None
    inspections: dict[str, WheelInspection] = {}
    downloaded: dict[str, Path] = {}
    total_bytes = 0

    if spec.kind == "file":
        path = spec.path or Path()
        if path.suffix == ".whl":
            inspection = inspect_wheel(path)
            name = inspection.name
            inspections[canonical_name(name)] = inspection
            resolution = _resolution_from_local(name, "wheel")
        elif is_sdist(path):
            sdist = inspect_sdist(path)
            name = sdist.name
            resolution = _resolution_from_local(name, "sdist")
        else:
            raise ConvertError(f"Unsupported local artifact: {path}")
    else:
        try:
            release = client.select_release(
                spec.name, spec.version, options.python_version
            )
        except PyPIError as exc:
            raise ConvertError(str(exc)) from exc
        resolution = resolve(
            client, spec.name, release.version,
            target_name=options.target_name,
            python_version=options.python_version,
            extras=options.extras,
        )

    root = resolution.root
    packages_to_inspect = [root]
    if options.download_deps or options.vendor_deps:
        packages_to_inspect += [
            p for c, p in sorted(resolution.packages.items()) if c != root.canonical
        ]
    for pkg in packages_to_inspect:
        inspection = _inspect_package(pkg, client, options, downloaded)
        if inspection is not None:
            inspections[canonical_name(inspection.name)] = inspection
            total_bytes += inspection.path.stat().st_size
    assessments = assess_resolution(resolution, inspections)
    licenses = {
        a.canonical: _license_of(resolution.packages.get(a.canonical), inspections)
        for a in assessments
    }
    return AnalysisResult(
        spec=spec,
        release=release,
        resolution=resolution,
        assessments=assessments,
        inspections=inspections,
        downloaded=downloaded,
        total_download_bytes=total_bytes,
        licenses=licenses,
        problems=problems,
    )


def _resolution_from_local(name: str, file_kind: str) -> Resolution:
    pkg = ResolvedPackage(
        name=name, canonical=canonical_name(name), version=None,
        file_kind=file_kind,
    )
    return Resolution(root=pkg, packages={pkg.canonical: pkg})


def _inspect_package(
    pkg: ResolvedPackage, client: PyPIClient, options: ConvertOptions,
    downloaded: dict[str, Path],
) -> WheelInspection | None:
    """Download and inspect the best wheel for *pkg* (never executes code)."""
    file = pkg.chosen_file
    if file is None or file.packagetype != "bdist_wheel":
        return None
    try:
        path = client.download(file, options.work_dir / "downloads")
    except PyPIError as exc:
        pkg.problems.append(f"download failed: {exc}")
        return None
    downloaded[pkg.canonical] = path
    try:
        return inspect_wheel(path)
    except WheelError as exc:
        pkg.problems.append(f"wheel inspection failed: {exc}")
        return None


def _license_of(pkg: ResolvedPackage | None, inspections: dict) -> str | None:
    if pkg is None:
        return None
    if pkg.release and pkg.release.license:
        text = pkg.release.license.strip()
        if text and "\n" not in text:
            return text
    inspection = inspections.get(pkg.canonical)
    if inspection and inspection.license and "\n" not in inspection.license:
        return inspection.license
    return None


def _vendor_tree(
    analysis: AnalysisResult, options: ConvertOptions, log
) -> tuple[Path, list[dict]]:
    """Stage 5 for hybrid mode: extract verified wheels into the tree."""
    out_dir = options.out_dir
    package_dir = out_dir / (analysis.release.name if analysis.release else
                             analysis.spec.name or "package")
    package_dir.mkdir(parents=True, exist_ok=True)
    entries: list[dict] = []
    vendored: list[tuple[ResolvedPackage, Path]] = [
        (analysis.resolution.root, analysis.downloaded.get(
            analysis.resolution.root.canonical))]
    if options.vendor_deps:
        vendored += [
            (pkg, analysis.downloaded.get(pkg.canonical))
            for canonical, pkg in sorted(analysis.resolution.packages.items())
            if canonical != analysis.resolution.root.canonical
        ]
    for pkg, wheel_path in vendored:
        if wheel_path is None:
            continue
        if pkg.file_kind != "wheel-target" and pkg.file_kind != "wheel-pure":
            continue
        inspection = analysis.inspections.get(pkg.canonical)
        if inspection is None or not inspection.record_verified:
            log(f"skip {pkg.canonical}: wheel integrity unverifiable")
            continue
        extract_wheel(wheel_path, package_dir)
        log(f"vendored {pkg.name}=={pkg.version} ({pkg.file_kind})")
        entries.append({
            "module": pkg.canonical,
            "version": pkg.version,
            "source": wheel_path.name,
            "source_sha256": sha256_file(wheel_path),
            "artifact": None,
            "external": list(inspection.external_dependencies),
        })
        # Validate any vendored ELF payloads for the target.
        if pkg.file_kind == "wheel-target":
            for member in inspection.extension_files + inspection.shared_libraries:
                artifact = package_dir / member
                if artifact.suffix == ".so":
                    try:
                        info = validate_artifact(artifact, options.target_name)
                        log(f"ELF {member}: {info.machine_name}")
                    except FileNotFoundError:
                        pass
    return package_dir, entries


def _build_native(
    analysis: AnalysisResult, options: ConvertOptions, log
) -> Path:
    """Hybrid native mode: compile the package from source with Phase 2."""
    from .builder import BuildOptions, build_package

    if analysis.release is None:
        raise ConvertError("Source builds need a PyPI release (sdist).")
    pkg = analysis.resolution.root
    sdist_file = pkg.release.sdist() if pkg.release else None
    if sdist_file is None:
        raise ConvertError(
            f"{pkg.name} has no source distribution; cannot compile from source."
        )
    client = PyPIClient()
    archive = client.download(sdist_file, options.work_dir / "downloads")
    log(f"downloaded {archive.name}")
    extracted = extract_sdist(archive, options.work_dir / "src")
    inner = _find_package_root(extracted, pkg.name)
    if inner is None:
        raise ConvertError(
            f"Could not locate the package directory for {pkg.name} inside "
            f"the sdist."
        )
    log(f"compiling {inner}")
    result = build_package(
        BuildOptions(
            source=inner,
            target_name=options.target_name,
            mode="native",
            fmt="native",
            optimization=options.cc_flags,
            out_dir=options.out_dir,
            work_dir=options.work_dir / "native",
            compiler=options.compiler,
            python_include=options.python_include,
            sysroot=options.sysroot,
        ),
        progress=None,
        log=log,
    )
    _write_dependency_manifest(analysis, options)
    return result.package_dir


def _find_package_root(extracted: Path, name: str) -> Path | None:
    normalized = name.lower().replace("-", "_")
    candidates = [p for p in extracted.iterdir() if p.is_dir()]
    for candidate in candidates:
        if candidate.name.lower() in {name.lower(), normalized}:
            return candidate
    for candidate in candidates:
        if (candidate / "__init__.py").is_file():
            return candidate
    return candidates[0] if candidates else None


def _write_dependency_manifest(
    analysis: AnalysisResult, options: ConvertOptions, path: Path | None = None
) -> Path:
    report = analysis.compatibility_report(options.target_name, options.mode)
    path = path or options.out_dir / "dependencies.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return path


def _tree_size(path: Path) -> int:
    if path.is_file():
        return path.stat().st_size
    return sum(item.stat().st_size for item in path.rglob("*") if item.is_file())


def convert(
    options: ConvertOptions,
    log=None,
) -> dict:
    """Full conversion; raises ConvertError on any failure (fail closed)."""
    started = time.monotonic()

    if log is None:
        log = print
    _validate(options)
    analysis = analyze(options, log=log)

    package_name = (
        analysis.release.name if analysis.release else analysis.spec.name
    ) or "package"
    if options.output is not None:
        if options.output.suffix:
            options.out_dir = (
                options.output.parent if options.output.parent != Path("") else Path(".")
            )
        else:
            options.out_dir = options.output
    report: dict = {
        "package": package_name,
        "version": analysis.release.version if analysis.release else None,
        "download_bytes": analysis.total_download_bytes,
    }

    if options.fmt == "mzx":
        base = _safe_name(package_name)
        report_path = (
            options.output.with_suffix(".compatibility.json")
            if options.output and options.output.suffix
            else options.out_dir / f"{base}.compatibility.json"
        )
        report_path.parent.mkdir(parents=True, exist_ok=True)
        compat = analysis.compatibility_report(options.target_name, options.mode)
        report_path.write_text(
            json.dumps(compat, indent=2, sort_keys=True) + "\n", encoding="utf-8"
        )
        raise ConvertError(
            "MZX packaging is pending the native/hybrid MZX module backends "
            "(Phase 5/6): the confirmed MZXL container writer and verifier are "
            "implemented, but an honest payload for a CPython-dependent package "
            "does not exist yet (the wheel binaries export the CPython ABI, not "
            f"the MZX ABI). A compatibility report was written to {report_path}."
        )

    if options.mode == "native":
        package_dir = _build_native(analysis, options, log)
    elif options.mode == "hybrid":
        package_dir, entries = _vendor_tree(analysis, options, log)
        if not entries:
            raise ConvertError(
                "No verified wheels could be staged for the hybrid tree; "
                "nothing was produced."
            )
        _write_dependency_manifest(analysis, options)
    else:  # portable
        raise ConvertError(
            "Portable MZX output requires the restricted-subset compiler "
            "(pending): only Python packages inside the documented subset "
            "could be packaged runtime-free, and none have been compiled yet."
        )

    elapsed = time.monotonic() - started
    report.update({
        "mode": options.mode,
        "target": options.target_name,
        "dependency_count": analysis.resolution.dependency_count(),
        "native_extension_count": analysis.native_extension_count(),
        "unsupported": analysis.unsupported(),
        "runtime_requirements": _runtime_requirements(analysis, options),
        "output": str(package_dir),
        "output_bytes": _tree_size(package_dir),
        "elapsed_seconds": round(elapsed, 2),
        "verification": (
            "build pipeline verification (sha256 + ELF)"
            if options.mode == "native"
            else "wheel RECORD sha256 + ELF architecture verified"
        ),
    })
    return report


def _runtime_requirements(analysis: AnalysisResult, options: ConvertOptions) -> list[str]:
    requirements = [
        (
            f"CPython {options.python_version}+ runtime (extension modules "
            f"are CPython ABI artifacts)"
        )
    ]
    external: set[str] = set()
    for assessment in analysis.assessments:
        external.update(assessment.external_dependencies)
    if external:
        requirements.append(
            "system libraries: " + ", ".join(sorted(external))
        )
    return requirements


def _validate(options: ConvertOptions) -> None:
    if options.mode not in {"native", "hybrid", "portable"}:
        raise ConvertError(
            f"Unknown mode {options.mode!r} (choose native, hybrid, portable)."
        )
    if options.fmt not in {"native", "mzx"}:
        raise ConvertError(f"Unknown format {options.fmt!r} (native or mzx).")
    try:
        get_target(options.target_name)
    except ValueError as exc:
        raise ConvertError(str(exc)) from exc


def _safe_name(name: str) -> str:
    return "".join(ch if ch.isalnum() or ch in "-_." else "_" for ch in name)
