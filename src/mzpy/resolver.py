"""Recursive PyPI dependency resolution.

BFS over requirement metadata from the PyPI JSON API. For every reachable
package it collects the union of version constraints from all requesters,
selects the newest release satisfying them (plus ``requires_python``),
picks the best distribution file for the target (target wheel > pure
wheel > sdist), and reports problems (missing packages, conflicting
constraints, unparsed requirements/markers) instead of silently skipping
them. Nothing is executed; metadata only.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field

from .markers import (
    default_environment,
    evaluate_marker,
    parse_specifier_set,
    parse_version,
    satisfies,
    target_environment,
)
from .pypi import PyPIClient, PyPIError, Release, ReleaseFile, canonical_name, release_from_api
from .wheels import (
    WheelInfo,
    parse_wheel_filename,
    wheel_platform_supported,
    wheel_python_supported,
)

MAX_PASSES = 8


class ResolutionError(RuntimeError):
    """Raised when resolution cannot even start (bad input, network)."""


@dataclass(frozen=True)
class Requirement:
    """A parsed PEP 508-style requirement string."""

    raw: str
    name: str
    canonical: str
    extras: tuple[str, ...] = ()
    specifiers: str | None = None  # None = unparseable, "" = any version
    marker: str | None = None

    @property
    def parsed_ok(self) -> bool:
        return self.specifiers is not None


_REQ_RE = re.compile(
    r"^\s*([A-Za-z0-9][A-Za-z0-9._-]*)\s*"  # name
    r"(\[[A-Za-z0-9,._-]+\])?\s*"  # extras
    r"(\([^)]*\))?\s*"  # (specifiers)
    r"((===|==|!=|~=|>=|<=|>|<)[^;]*)?\s*"  # bare specifiers
    r"(;\s*(.+))?\s*$"  # marker
)


def parse_requirement(text: str) -> Requirement:
    """Parse a requirement string; unparsable parts are flagged, not guessed."""
    match = _REQ_RE.match(text)
    if not match:
        return Requirement(raw=text, name="", canonical="", specifiers=None)
    name = match.group(1)
    extras: tuple[str, ...] = ()
    if match.group(2):
        extras = tuple(
            part.strip() for part in match.group(2)[1:-1].split(",") if part.strip()
        )
    specifiers = ""
    if match.group(3):  # parenthesized form
        specifiers = match.group(3)[1:-1].strip()
    elif match.group(4):  # bare form
        specifiers = match.group(4).strip()
    parsed = parse_specifier_set(specifiers)
    # Group 7 is the marker text itself; group 6 includes the leading
    # ";", which would defeat marker parsing and (fail-open) activate
    # every extras-gated dependency as a hard requirement.
    marker = match.group(7)
    return Requirement(
        raw=text,
        name=name,
        canonical=canonical_name(name),
        extras=extras,
        specifiers=(specifiers if parsed is not None else None),
        marker=marker,
    )


@dataclass
class ResolvedPackage:
    """One package in the resolved graph."""

    name: str
    canonical: str
    version: str | None = None
    requirement: str = ""
    required_by: list[str] = field(default_factory=list)
    release: Release | None = None
    chosen_file: ReleaseFile | None = None
    file_kind: str = ""  # "wheel-target" | "wheel-pure" | "sdist" | ""
    wheel: WheelInfo | None = None
    constraints: list[str] = field(default_factory=list)
    problems: list[str] = field(default_factory=list)

    def describe_file(self) -> str:
        if self.chosen_file is None:
            return "none"
        return f"{self.chosen_file.filename} ({self.file_kind})"


@dataclass
class Resolution:
    """Result of dependency resolution for one root package."""

    root: ResolvedPackage
    packages: dict[str, ResolvedPackage]
    problems: list[str] = field(default_factory=list)
    unparsed_requirements: list[str] = field(default_factory=list)
    environment: dict[str, str] = field(default_factory=dict)

    @property
    def ok(self) -> bool:
        return not self.problems and not self.unparsed_requirements and all(
            pkg.version is not None and not pkg.problems
            for pkg in self.packages.values()
        )

    def dependency_count(self) -> int:
        return max(0, len(self.packages) - 1)

    def manifest(self) -> dict:
        return {
            "root": self.root.canonical,
            "packages": [
                {
                    "name": pkg.name,
                    "canonical": pkg.canonical,
                    "version": pkg.version,
                    "required_by": sorted(set(pkg.required_by)),
                    "requirement": pkg.requirement,
                    "constraints": sorted(set(pkg.constraints)),
                    "file": pkg.describe_file(),
                    "requires_python": (
                        pkg.release.requires_python if pkg.release else None
                    ),
                    "problems": pkg.problems,
                }
                for pkg in sorted(self.packages.values(), key=lambda p: p.canonical)
            ],
            "problems": self.problems,
            "unparsed_requirements": self.unparsed_requirements,
        }


def _active(req: Requirement, env: dict[str, str], extras: tuple[str, ...]) -> bool:
    if not req.marker:
        return True
    if evaluate_marker(req.marker, {**env, "extra": ""}):
        return True
    return any(
        evaluate_marker(req.marker, {**env, "extra": extra}) for extra in extras
    )


def _pick_file(
    release: Release, target_name: str, python_version: str
) -> tuple[ReleaseFile | None, str, WheelInfo | None]:
    """Best file: platform wheel for the target, then pure wheel, then sdist.

    ``wheel-target`` is reserved for wheels with a real platform tag
    matching the target (a compiled or optimized artifact); pure
    ``py3-none-any`` wheels are ``wheel-pure``.
    """
    pure: ReleaseFile | None = None
    for file in release.wheels():
        info = parse_wheel_filename(file.filename)
        has_any = any(tag == "any" for tag in info.tags.platform_tags)
        if has_any:
            if wheel_python_supported(info.tags, python_version):
                pure = pure or file
            continue
        if not wheel_platform_supported(info.tags, target_name):
            continue
        if wheel_python_supported(info.tags, python_version):
            return file, "wheel-target", info
    if pure is not None:
        return pure, "wheel-pure", parse_wheel_filename(pure.filename)
    sdist = release.sdist()
    if sdist is not None:
        return sdist, "sdist", None
    return None, "", None


def _select_for_constraints(
    client: PyPIClient, name: str, spec_texts: list[str], python_version: str
) -> Release:
    """Newest release satisfying the union of all requester constraints.

    Version filtering uses the project payload (one API call), so no
    per-candidate requests are needed; only the finally selected release
    is fetched for its dependency metadata.
    """
    specs = []
    for text in spec_texts:
        parsed = parse_specifier_set(text)
        if parsed is None:
            raise PyPIError(f"unparsable version constraint {text!r} for {name}")
        specs.extend(parsed)
    py = parse_version(python_version)
    skipped: list[str] = []
    for version, key, requires_python, has_files, _all_yanked in client.versions(name):
        if version.is_prerelease:
            continue
        verdict = satisfies(version, specs)
        if verdict is not True:
            continue  # False or undecidable: fail closed on this candidate
        if not has_files:
            skipped.append(f"{key}: no downloadable files")
            continue
        if requires_python:
            specs_py = parse_specifier_set(requires_python)
            if specs_py is None or py is None:
                skipped.append(f"{key}: unparseable requires_python")
                continue
            verdict = satisfies(py, specs_py)
            if verdict is not True:
                skipped.append(
                    f"{key}: requires_python {requires_python} "
                    f"excludes python {python_version}"
                )
                continue
        return release_from_api(client.release(name, key))
    detail = ", ".join(s for s in spec_texts if s) or "any"
    raise PyPIError(
        f"no release of {name} satisfies the combined constraints: {detail}"
        + (f" ({'; '.join(skipped)})" if skipped else "")
    )


def resolve(
    client: PyPIClient,
    name: str,
    version: str | None = None,
    *,
    target_name: str,
    python_version: str,
    extras: tuple[str, ...] = (),
) -> Resolution:
    """Resolve the full dependency graph of *name* for one target."""
    base_env = target_environment(default_environment(), target_name)
    root_text = f"{name}{'' if version is None else f'=={version}'}"
    root_req = parse_requirement(root_text)

    packages: dict[str, ResolvedPackage] = {}

    def ensure(canonical: str, display: str, requirement: str, via: str) -> ResolvedPackage:
        if canonical not in packages:
            packages[canonical] = ResolvedPackage(
                name=display, canonical=canonical, requirement=requirement
            )
        pkg = packages[canonical]
        if via and via not in pkg.required_by:
            pkg.required_by.append(via)
        return pkg

    root = ensure(
        root_req.canonical or canonical_name(name), name, root_req.raw, ""
    )
    unparsed: set[str] = set()
    constraints: dict[str, list[str]] = {}

    def note_constraint(canonical: str, spec: str) -> bool:
        known = constraints.setdefault(canonical, [])
        if spec and spec not in known:
            known.append(spec)
            return True
        return False

    if not root_req.parsed_ok:
        root.problems.append(f"unparsable root requirement: {root_req.raw!r}")
    note_constraint(root.canonical, root_req.specifiers or "")

    for _ in range(MAX_PASSES):
        changed = False
        seen: set[str] = set()
        frontier: list[str] = [root.canonical]
        while frontier:
            canonical = frontier.pop()
            if canonical in seen:
                continue
            seen.add(canonical)
            pkg = packages[canonical]
            try:
                release = _select_for_constraints(
                    client, pkg.name, constraints.get(canonical, [""]), python_version
                )
            except PyPIError as exc:
                message = str(exc)
                if message not in pkg.problems:
                    pkg.problems.append(message)
                    changed = True
                continue
            if pkg.release is None or pkg.version != release.version:
                pkg.version = release.version
                pkg.release = release
                changed = True
            file, kind, wheel = _pick_file(release, target_name, python_version)
            if pkg.chosen_file is None or pkg.file_kind != kind or changed:
                pkg.chosen_file, pkg.file_kind, pkg.wheel = file, kind, wheel
            if file is None:
                problem = (
                    f"no compatible distribution for target {target_name} "
                    f"(python {python_version})"
                )
                if problem not in pkg.problems:
                    pkg.problems.append(problem)
                    changed = True
            elif pkg.problems and pkg.problems[-1].startswith(
                "no compatible distribution"
            ):
                pkg.problems = [
                    p for p in pkg.problems
                    if not p.startswith("no compatible distribution")
                ]
            for raw in release.requires_dist:
                req = parse_requirement(raw)
                if not req.parsed_ok:
                    unparsed.add(raw)
                    continue
                if not _active(req, base_env, extras):
                    continue
                ensure(req.canonical, req.name, req.raw, pkg.canonical)
                if note_constraint(req.canonical, req.specifiers or ""):
                    changed = True
                frontier.append(req.canonical)
        if not changed:
            break

    resolution = Resolution(
        root=root, packages=packages, environment=base_env
    )
    resolution.unparsed_requirements = sorted(unparsed)
    for pkg in packages.values():
        resolution.problems.extend(
            f"{pkg.canonical}: {problem}" for problem in pkg.problems
        )
    return resolution
