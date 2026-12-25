"""Package classification and compile-backend selection.

Classification uses only structural evidence: wheel tags, the files
inside a wheel, the build generator recorded in the WHEEL file, and
DT_NEEDED strings of contained ELFs. Language attribution is reported
only when the evidence names it; otherwise the extension is "compiled
extension (language unknown)".
"""

from __future__ import annotations

from dataclasses import dataclass

from .resolver import Resolution, ResolvedPackage
from .wheels import WheelInspection

#: Kind reported per package (task taxonomy).
KIND_PURE = "pure-python"
KIND_C = "c-extension"
KIND_CPP = "cpp-extension"
KIND_RUST = "rust-extension"
KIND_COMPILED_UNKNOWN = "compiled-extension"
KIND_SHARED_LIB = "native-shared-library"
KIND_SOURCE = "source-distribution"
KIND_EXTERNAL = "external-system-dependency"

#: Backend recommendation for a package on a given target.
BACKEND_HYBRID_WHEEL = "hybrid-prebuilt"  # repackage target wheel
BACKEND_HYBRID_COMPILE = "hybrid-compile"  # Cython/CPython extension build
BACKEND_PORTABLE = "portable-source"  # pure Python, packageable as source
BACKEND_SYSTEM = "system"  # outside PyPI


@dataclass(frozen=True)
class PackageAssessment:
    canonical: str
    kind: str
    language: str | None
    backend: str
    notes: tuple[str, ...]
    native_extension_count: int
    shared_library_count: int
    external_dependencies: tuple[str, ...]


def _generator_language(generator: str | None) -> str | None:
    if not generator:
        return None
    lowered = generator.lower()
    if "maturin" in lowered or "rust" in lowered:
        return "rust"
    if "cffi" in lowered:
        return "c"
    if "skbuild" in lowered or "cmake" in lowered:
        return "c++"
    if "setuptools" in lowered or "bdist" in lowered or "wheel" in lowered:
        return None  # setuptools builds both C and C++; unknown
    return None


def assess_package(pkg: ResolvedPackage, inspection: WheelInspection | None) -> PackageAssessment:
    """Classify one resolved package from its wheel inspection (if any)."""
    notes: list[str] = []
    if inspection is None:
        # Classification from file selection only (no download).
        if pkg.file_kind == "wheel-target":
            kind, language = KIND_COMPILED_UNKNOWN, None
            backend = BACKEND_HYBRID_WHEEL
            notes.append(
                "target wheel selected (platform-specific binary); contents "
                "not downloaded during this analysis"
            )
        elif pkg.file_kind == "wheel-pure":
            kind, language = KIND_PURE, None
            backend = BACKEND_PORTABLE
            notes.append("pure wheel tag (py3-none-any)")
        elif pkg.file_kind == "sdist":
            kind, language = KIND_SOURCE, None
            backend = BACKEND_HYBRID_COMPILE
            notes.append("source distribution: classification requires a build")
        else:
            kind, language = KIND_SOURCE, None
            backend = BACKEND_SYSTEM
    elif inspection.extension_files:
        language = _generator_language(inspection.generator)
        base = inspection.name.lower()
        if language == "rust" or "rust" in base:
            kind = KIND_RUST
        elif language == "c++":
            kind = KIND_CPP
        elif language == "c":
            kind = KIND_C
        else:
            kind = KIND_COMPILED_UNKNOWN
            notes.append("extension language not recorded in wheel metadata")
        backend = (
            BACKEND_HYBRID_WHEEL if pkg.file_kind == "wheel-target"
            else BACKEND_HYBRID_COMPILE
        )
    elif inspection.shared_libraries:
        kind, language = KIND_SHARED_LIB, None
        backend = BACKEND_HYBRID_WHEEL if pkg.file_kind == "wheel-target" else BACKEND_SYSTEM
        notes.append("bundles non-module shared libraries")
    else:
        kind, language = KIND_PURE, None
        backend = (
            BACKEND_HYBRID_WHEEL if pkg.file_kind == "wheel-target"
            else BACKEND_PORTABLE
        )
    return PackageAssessment(
        canonical=pkg.canonical,
        kind=kind,
        language=language,
        backend=backend,
        notes=tuple(notes),
        native_extension_count=len(inspection.extension_files) if inspection else 0,
        shared_library_count=len(inspection.shared_libraries) if inspection else 0,
        external_dependencies=inspection.external_dependencies if inspection else (),
    )


def assess_resolution(resolution: Resolution, inspections: dict[str, WheelInspection]) -> list[PackageAssessment]:
    return [
        assess_package(pkg, inspections.get(pkg.canonical))
        for pkg in sorted(resolution.packages.values(), key=lambda p: p.canonical)
    ]


def unsupported_for_mzx(assessments: list[PackageAssessment]) -> list[str]:
    """Packages that cannot become runtime-free native MZX modules today.

    Every Python-importable package requires a CPython runtime unless a
    restricted-subset compiler covers it (not implemented); compiled
    extensions additionally need their target binaries.
    """
    blocked: list[str] = []
    for assessment in assessments:
        if assessment.kind == KIND_EXTERNAL:
            continue
        blocked.append(
            f"{assessment.canonical} ({assessment.kind}): needs the restricted-"
            f"native compiler or a CPython-hybrid MZX backend (pending)"
        )
    return blocked
