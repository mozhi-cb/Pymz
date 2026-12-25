"""Source distribution analysis (safe tar handling, static metadata only).

Sdists are never executed: metadata comes from ``PKG-INFO``, and setup.py
is at most read as text (its presence is recorded, its code is never run).
Extraction enforces path safety and rejects symlinks/hardlinks.
"""

from __future__ import annotations

import email.parser
import tarfile
from dataclasses import dataclass
from pathlib import Path, PurePosixPath

SDIST_SUFFIXES = (".tar.gz", ".tgz", ".zip")


class SdistError(ValueError):
    """Raised for malformed or unsafe source distributions."""


@dataclass(frozen=True)
class SdistInspection:
    path: Path
    name: str
    version: str
    summary: str
    license: str | None
    homepage: str | None
    requires_python: str | None
    requires_dist: tuple[str, ...]
    root: str  # top-level directory inside the archive
    py_files: tuple[str, ...]
    setup_py: bool
    setup_cfg: bool
    pyproject_toml: bool


def is_sdist(path: Path) -> bool:
    return path.suffix in SDIST_SUFFIXES or str(path.name).endswith(SDIST_SUFFIXES)


def inspect_sdist(path: Path) -> SdistInspection:
    """Inspect a .tar.gz sdist without extracting or executing anything."""
    if not tarfile.is_tarfile(path):
        raise SdistError(f"{path}: not a tar archive.")
    py_files: list[str] = []
    root = ""
    with tarfile.open(path, "r:*") as archive:
        members = archive.getmembers()
        for member in members:
            if not _safe_member(member.name):
                raise SdistError(f"Unsafe path in sdist: {member.name!r}")
            if member.issym() or member.islnk():
                raise SdistError(f"Link entry in sdist: {member.name!r}")
            parts = PurePosixPath(member.name).parts
            if not root and parts:
                root = parts[0]
            if member.isfile() and member.name.endswith(".py"):
                py_files.append(member.name)
        pkg_info = next(
            (m for m in members if m.isfile() and _is_pkg_info(m.name)), None
        )
        if pkg_info is None:
            raise SdistError(f"{path}: sdist has no PKG-INFO.")
        text = archive.extractfile(pkg_info).read().decode(  # type: ignore[union-attr]
            "utf-8", errors="replace"
        )
    message = email.parser.Parser().parsestr(text)
    return SdistInspection(
        path=path,
        name=message.get("Name", ""),
        version=message.get("Version", ""),
        summary=message.get("Summary", ""),
        license=message.get("License") or None,
        homepage=message.get("Home-page") or None,
        requires_python=message.get("Requires-Python"),
        requires_dist=tuple(message.get_all("Requires-Dist") or ()),
        root=root,
        py_files=tuple(sorted(py_files)),
        setup_py=any(m.name == f"{root}/setup.py" for m in members),
        setup_cfg=any(m.name == f"{root}/setup.cfg" for m in members),
        pyproject_toml=any(m.name == f"{root}/pyproject.toml" for m in members),
    )


def extract_sdist(path: Path, dest_dir: Path) -> Path:
    """Safely extract an sdist into *dest_dir* and return its root dir."""
    if not tarfile.is_tarfile(path):
        raise SdistError(f"{path}: not a tar archive.")
    dest_dir.mkdir(parents=True, exist_ok=True)
    with tarfile.open(path, "r:*") as archive:
        for member in archive.getmembers():
            if not _safe_member(member.name):
                raise SdistError(f"Unsafe path in sdist: {member.name!r}")
            if member.issym() or member.islnk():
                raise SdistError(f"Link entry in sdist: {member.name!r}")
        archive.extractall(dest_dir, filter="data")
    root = dest_dir / (inspect_sdist(path).root or ".")
    return root


def _safe_member(name: str) -> bool:
    if name.startswith(("/", "\\")):
        return False
    if "\\" in name or "\x00" in name:
        return False
    return all(part not in {"", ".", ".."} for part in PurePosixPath(name).parts)


def _is_pkg_info(name: str) -> bool:
    parts = PurePosixPath(name).parts
    return len(parts) == 2 and parts[1] == "PKG-INFO"
