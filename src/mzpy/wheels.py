"""Wheel filename parsing, safe inspection, and integrity verification.

Wheels are zip files; inspection is read-only and structural. Extraction
enforces path-traversal safety (no absolute paths, no ``..``, no
backslashes, no symlink entries) and every file's SHA-256 is verified
against ``RECORD`` when present. setup.py is never executed — metadata
comes from ``*.dist-info/METADATA`` / ``WHEEL``.
"""

from __future__ import annotations

import base64
import hashlib
import re
import zipfile
from dataclasses import dataclass
from pathlib import Path, PurePosixPath

from .elfinfo import needed_libraries_from_bytes

WHEEL_EXTENSION = ".whl"
#: Unix file-type mask and the symlink type value, from the mode bits
#: stored in zip external attributes (only exact symlink types are
#: rejected; zero/absent Unix attrs are accepted as regular data).
S_IFMT = 0o170000
S_IFLNK = 0o120000

#: Shared libraries considered part of the base platform image rather
#: than "external system dependencies" delivered outside PyPI.
BASE_SYSTEM_LIBS = frozenset({
    "libc.so", "libc.so.6", "libm.so", "libm.so.6", "libdl.so", "libdl.so.2",
    "libpthread.so", "libpthread.so.0", "librt.so", "librt.so.1",
    "libutil.so", "libutil.so.1", "ld-linux-aarch64.so.1",
    "ld-linux-x86-64.so.2", "ld-linux.so.2", "libgcc_s.so", "libgcc_s.so.1",
    "libstdc++.so", "libstdc++.so.6",
})


class WheelError(ValueError):
    """Raised for malformed, unsafe, or failing-integrity wheels."""


@dataclass(frozen=True)
class WheelTags:
    python_tags: tuple[str, ...]
    abi_tags: tuple[str, ...]
    platform_tags: tuple[str, ...]

    def summary(self) -> str:
        return "-".join(
            ".".join(tags) for tags in
            (self.python_tags, self.abi_tags, self.platform_tags)
        )


@dataclass(frozen=True)
class WheelInfo:
    """Parsed wheel filename."""

    filename: str
    name: str  # normalized distribution name (dashes, lowercase)
    version: str
    tags: WheelTags


def parse_wheel_filename(filename: str) -> WheelInfo:
    """Parse ``name-version(-build)?-pytag-abitag-plattag.whl`` (PEP 427)."""
    stem = filename[:-4] if filename.endswith(WHEEL_EXTENSION) else filename
    parts = stem.split("-")
    if len(parts) not in (5, 6):
        raise WheelError(f"Malformed wheel filename: {filename}")
    name, version = parts[0], parts[1]
    tags = WheelTags(
        python_tags=tuple(parts[-3].split(".")),
        abi_tags=tuple(parts[-2].split(".")),
        platform_tags=tuple(parts[-1].split(".")),
    )
    for tag in tags.python_tags + tags.abi_tags + tags.platform_tags:
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._+-]*", tag):
            raise WheelError(f"Malformed wheel tag {tag!r} in: {filename}")
    return WheelInfo(
        filename=filename,
        name=re.sub(r"[-_.]+", "-", name).lower(),
        version=version,
        tags=tags,
    )


def wheel_platform_supported(tags: WheelTags, target_name: str) -> bool:
    """True when any (python, abi, platform) tag triple fits the target.

    PEP 600 manylinux tags carry one or more ``_<major>_<minor>`` pairs
    (e.g. ``manylinux_2_27_aarch64``), older compat tags glue the glibc
    version to the family (``manylinux2014_aarch64``), and bare
    ``linux_aarch64`` is the unversioned form — all of them qualify.
    """
    for platform in tags.platform_tags:
        if platform == "any":
            return True
        if target_name == "linux-aarch64":
            if platform == "aarch64" or re.fullmatch(
                r"(many|musl)?linux(_?[0-9]+)*_aarch64", platform
            ):
                return True
        elif target_name == "android-arm64" and re.fullmatch(
            r"android(_?[0-9]+)*_aarch64", platform
        ):
            # No established manylinux-equivalent exists for Android CPython
            # wheels on PyPI; only explicit android tags would qualify.
            return True
    return False


def wheel_python_supported(tags: WheelTags, python_version: str) -> bool:
    """True when a python/abi tag pair matches the interpreter version."""
    digits = re.fullmatch(r"3\.([0-9]+)", python_version)
    if digits is None:
        return False
    minor = int(digits.group(1))
    abi_ours = f"cp3{minor}"
    for python in tags.python_tags:
        py_ok = False
        if python in {"py3", "py2.py3"}:
            py_ok = True
        elif python.startswith("cp3") and python[3:].isdigit() or python.startswith("py3") and python[3:].isdigit():
            py_ok = int(python[3:]) <= minor
        if not py_ok:
            continue
        for abi in tags.abi_tags:
            if abi in {"none", "abi3"}:
                return True
            if abi == abi_ours:
                return True
    return False


def wheel_compatible(wheel: WheelInfo, target_name: str, python_version: str) -> bool:
    return wheel_platform_supported(wheel.tags, target_name) and \
        wheel_python_supported(wheel.tags, python_version)


@dataclass(frozen=True)
class WheelInspection:
    """Everything learned from one wheel without executing anything."""

    path: Path
    name: str
    version: str
    tags: WheelTags
    summary: str
    license: str | None
    homepage: str | None
    requires_python: str | None
    requires_dist: tuple[str, ...]
    generator: str | None
    python_modules: tuple[str, ...]  # top-level importable names
    py_files: tuple[str, ...]
    extension_files: tuple[str, ...]  # compiled Python extension modules
    shared_libraries: tuple[str, ...]  # bundled non-module .so/.dylib
    data_files: tuple[str, ...]
    entry_points: dict[str, tuple[str, ...]]
    record_verified: bool
    record_errors: tuple[str, ...]
    external_dependencies: tuple[str, ...]  # DT_NEEDED beyond base libs


def _safe_member(name: str) -> bool:
    """Reject absolute paths, traversal, drive letters, backslashes, NULs."""
    if name.startswith(("/", "\\")):
        return False
    head = name.split("/", 1)[0]
    if re.fullmatch(r"[A-Za-z]:.*", head):
        return False
    if "\\" in name or "\x00" in name:
        return False
    return all(part not in {".", ".."} for part in PurePosixPath(name).parts)


def _read_text(archive: zipfile.ZipFile, member: str) -> str:
    return archive.read(member).decode("utf-8", errors="replace")


def _parse_headers(text: str) -> dict[str, str]:
    headers: dict[str, str] = {}
    for line in text.split("\n\n", 1)[0].splitlines():
        if ":" in line:
            key, value = line.split(":", 1)
            headers.setdefault(key.strip().lower(), value.strip())
    return headers


def _parse_requires_dist(text: str) -> list[str]:
    found: list[str] = []
    for line in text.split("\n\n", 1)[0].splitlines():
        if line.startswith("Requires-Dist:"):
            found.append(line.split(":", 1)[1].strip())
    return found


def _parse_entry_points(text: str) -> dict[str, tuple[str, ...]]:
    sections: dict[str, tuple[str, ...]] = {}
    current: str | None = None
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        if stripped.startswith("[") and stripped.endswith("]"):
            current = stripped[1:-1]
            sections.setdefault(current, ())
        elif current and "=" in stripped:
            name, value = stripped.split("=", 1)
            sections[current] = (*sections[current], f"{name.strip()} = {value.strip()}")
    return sections


def _classify_members(names: list[str], dist_info: str):
    py_files: list[str] = []
    extension_files: list[str] = []
    shared_libraries: list[str] = []
    data_files: list[str] = []
    for name in names:
        if name.startswith(dist_info) or name.endswith(("/",)):
            continue
        lower = name.lower()
        if lower.endswith((".so", ".pyd", ".dylib")):
            directory = PurePosixPath(name).parent.name
            base = PurePosixPath(name).name
            is_bundled_lib = (
                lower.endswith(".dylib")
                or directory.endswith(".libs")
                or base.startswith("lib")
                or ".so." in base  # versioned libfoo.so.1 style
            )
            if is_bundled_lib:
                shared_libraries.append(name)
            else:
                extension_files.append(name)
        elif lower.endswith(".py"):
            py_files.append(name)
        else:
            data_files.append(name)
    return py_files, extension_files, shared_libraries, data_files


def inspect_wheel(path: Path) -> WheelInspection:
    """Inspect a wheel: metadata, contents, native extensions, integrity."""
    info = parse_wheel_filename(path.name)
    if not zipfile.is_zipfile(path):
        raise WheelError(f"{path}: not a zip archive.")
    record_errors: list[str] = []
    record_verified = False

    with zipfile.ZipFile(path) as archive:
        names = archive.namelist()
        for name in names:
            if not _safe_member(name):
                raise WheelError(f"Unsafe path in wheel: {name!r}")
            mode = archive.getinfo(name).external_attr >> 16
            if (mode & S_IFMT) == S_IFLNK:
                raise WheelError(f"Symlink entry in wheel: {name!r}")

        dist_info = next(
            (n[: -len("METADATA")] for n in names if n.endswith(".dist-info/METADATA")),
            None,
        )
        if dist_info is None:
            raise WheelError(f"{path}: wheel has no .dist-info/METADATA.")

        metadata_text = _read_text(archive, dist_info + "METADATA")
        wheel_text = (
            _read_text(archive, dist_info + "WHEEL")
            if dist_info + "WHEEL" in names else ""
        )
        entry_points_text = (
            _read_text(archive, dist_info + "entry_points.txt")
            if dist_info + "entry_points.txt" in names else ""
        )
        metadata = _parse_headers(metadata_text)

        record_name = dist_info + "RECORD"
        if record_name in names:
            record_verified, record_errors = _verify_record(archive, record_name)
        else:
            record_errors.append("RECORD missing; integrity not verifiable")

        py_files, extension_files, shared_libraries, data_files = _classify_members(
            names, dist_info
        )
        top_levels = sorted({
            (name.split("/", 1)[0] if "/" in name else name[:-3])
            for name in py_files
        })
        external = _collect_external_libraries(archive, extension_files)

    return WheelInspection(
        path=path,
        name=metadata.get("name") or info.name,
        version=metadata.get("version") or info.version,
        tags=info.tags,
        summary=metadata.get("summary") or "",
        license=metadata.get("license") or None,
        homepage=metadata.get("home-page") or None,
        requires_python=metadata.get("requires-python"),
        requires_dist=tuple(_parse_requires_dist(metadata_text)),
        generator=_parse_headers(wheel_text).get("generator"),
        python_modules=tuple(top_levels),
        py_files=tuple(sorted(py_files)),
        extension_files=tuple(sorted(extension_files)),
        shared_libraries=tuple(sorted(shared_libraries)),
        data_files=tuple(sorted(data_files)),
        entry_points=_parse_entry_points(entry_points_text),
        record_verified=record_verified,
        record_errors=tuple(record_errors),
        external_dependencies=tuple(sorted(external)),
    )


def _verify_record(
    archive: zipfile.ZipFile, record_name: str
) -> tuple[bool, list[str]]:
    """Verify every RECORD sha256 entry; returns (ok, errors)."""
    errors: list[str] = []
    for line in _read_text(archive, record_name).splitlines():
        if not line.strip():
            continue
        parts = line.split(",")
        member, digest = parts[0], parts[1] if len(parts) > 1 else ""
        if not digest:
            continue  # RECORD itself and signature lines carry no hash
        algorithm, _, encoded = digest.partition("=")
        if algorithm != "sha256" or not encoded:
            errors.append(f"{member}: unsupported digest {digest!r}")
            continue
        try:
            expected = base64.urlsafe_b64decode(encoded + "=" * (-len(encoded) % 4))
            actual = hashlib.sha256(archive.read(member)).digest()
        except KeyError:
            errors.append(f"{member}: listed in RECORD but missing from wheel")
            continue
        if actual != expected:
            errors.append(f"{member}: RECORD sha256 mismatch")
    return not errors, errors


def _collect_external_libraries(
    archive: zipfile.ZipFile, extension_files: list[str]
) -> set[str]:
    """DT_NEEDED names from contained ELFs, minus base platform libs."""
    external: set[str] = set()
    for name in extension_files:
        try:
            for needed in needed_libraries_from_bytes(archive.read(name), name):
                if needed not in BASE_SYSTEM_LIBS:
                    external.add(needed)
        except ValueError:
            external.add(f"{name}: unparsable or non-ELF binary")
    return external


def extract_wheel(path: Path, dest_dir: Path) -> Path:
    """Safely extract a wheel into *dest_dir* after re-checking members."""
    if not zipfile.is_zipfile(path):
        raise WheelError(f"{path}: not a zip archive.")
    dest_dir.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(path) as archive:
        for name in archive.namelist():
            if not _safe_member(name):
                raise WheelError(f"Unsafe path in wheel: {name!r}")
            mode = archive.getinfo(name).external_attr >> 16
            if (mode & S_IFMT) == S_IFLNK:
                raise WheelError(f"Symlink entry in wheel: {name!r}")
        archive.extractall(dest_dir)
    return dest_dir
