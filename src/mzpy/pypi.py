"""PyPI input parsing, metadata resolution, and hash-verified downloads.

Never executes downloaded code: metadata comes from the PyPI JSON API and
from static files inside wheels/sdists (METADATA, PKG-INFO). setup.py is
read as text at most, never run.
"""

from __future__ import annotations

import hashlib
import json
import re
import urllib.error
import urllib.request
from dataclasses import dataclass
from pathlib import Path
from urllib.parse import urlsplit

from .markers import parse_specifier_set, parse_version, satisfies

DEFAULT_INDEX = "https://pypi.org"
API_TIMEOUT = 60

PYPI_HOSTS = ("pypi.org", "www.pypi.org")


class PyPIError(RuntimeError):
    """Raised for network, API, and input-parsing failures."""


@dataclass(frozen=True)
class InputSpec:
    """What the user asked for, normalized."""

    kind: str  # "name", "url", "file"
    name: str  # project name ("" for local files until inspected)
    version: str | None  # requested version or None for latest
    url: str | None  # source URL for kind "url"
    path: Path | None  # local file path for kind "file"

    def describe(self) -> str:
        if self.kind == "file":
            return str(self.path)
        if self.kind == "url":
            return self.url
        return self.name + (f"=={self.version}" if self.version else "")


_NAME_RE = re.compile(r"^[A-Za-z0-9]([A-Za-z0-9._-]*[A-Za-z0-9])?$")


def canonical_name(name: str) -> str:
    return re.sub(r"[-_.]+", "-", name).lower()


def parse_input(text: str) -> InputSpec:
    """Classify converter input: PyPI URL, project name, or local file."""
    text = text.strip()
    if not text:
        raise PyPIError("Empty input.")
    if text.startswith(("http://", "https://")):
        return _parse_url(text)
    if text.startswith(("file://", "/")) or (
        Path(text).suffix in {".whl", ".tar.gz", ".tgz", ".zip"} and Path(text).exists()
    ):
        path = Path(text.removeprefix("file://"))
        if not path.is_file():
            raise PyPIError(f"No such file: {path}")
        return InputSpec(kind="file", name="", version=None, url=None, path=path)
    match = re.match(r"^([A-Za-z0-9][A-Za-z0-9._-]*)\s*==\s*([^\s]+)$", text)
    if match:
        return InputSpec(kind="name", name=match.group(1), version=match.group(2),
                         url=None, path=None)
    if _NAME_RE.match(text) and "/" not in text:
        return InputSpec(kind="name", name=text, version=None, url=None, path=None)
    raise PyPIError(
        f"Unrecognized input {text!r}: expected a PyPI project URL, a project "
        f"name, or a local .whl/.tar.gz file."
    )


def _parse_url(url: str) -> InputSpec:
    parts = urlsplit(url)
    host = (parts.hostname or "").lower()
    if host not in PYPI_HOSTS:
        raise PyPIError(
            f"Only pypi.org URLs are supported (got host {host!r}). "
            f"Pass a project URL like https://pypi.org/project/manim/ or a "
            f"local file instead."
        )
    segments = [seg for seg in parts.path.split("/") if seg]
    if not segments or segments[0] not in {"project", "pypi"}:
        raise PyPIError(
            f"Unsupported PyPI URL path {parts.path!r}: expected "
            f"/project/<name>/ or /pypi/<name>/."
        )
    if segments[0] == "project" and not 2 <= len(segments) <= 3:
        raise PyPIError(f"Unsupported PyPI URL path {parts.path!r}.")
    if segments[0] == "pypi" and not 2 <= len(segments) <= 4:
        raise PyPIError(f"Unsupported PyPI URL path {parts.path!r}.")
    if segments[0] == "pypi" and len(segments) == 4 and segments[3] != "json":
        raise PyPIError(f"Unsupported PyPI URL path {parts.path!r}.")
    name = segments[1]
    if not _NAME_RE.match(name):
        raise PyPIError(f"Invalid project name in URL: {name!r}.")
    version = segments[2] if len(segments) >= 3 and segments[2] != "json" else None
    return InputSpec(kind="url", name=name, version=version, url=url, path=None)


@dataclass(frozen=True)
class ReleaseFile:
    """One distributable file of a release."""

    filename: str
    url: str
    packagetype: str  # "sdist" or "bdist_wheel"
    sha256: str
    size: int
    requires_python: str | None


@dataclass(frozen=True)
class Release:
    """A selected release with its files."""

    name: str
    version: str
    requires_python: str | None
    files: tuple[ReleaseFile, ...]
    requires_dist: tuple[str, ...]
    summary: str
    license: str | None
    homepage: str | None

    def wheels(self) -> tuple[ReleaseFile, ...]:
        return tuple(f for f in self.files if f.packagetype == "bdist_wheel")

    def sdist(self) -> ReleaseFile | None:
        for f in self.files:
            if f.packagetype == "sdist":
                return f
        return None


class PyPIClient:
    """Minimal PyPI JSON API client with on-disk caching."""

    def __init__(self, index: str = DEFAULT_INDEX, cache_dir: Path | None = None) -> None:
        self.index = index.rstrip("/")
        if cache_dir is None:
            import os

            base = os.environ.get("XDG_CACHE_HOME") or str(Path.home() / ".cache")
            cache_dir = Path(base) / "pymz"
        self.cache_dir = cache_dir
        self.cache_dir.mkdir(parents=True, exist_ok=True)

    def versions(self, name: str) -> list[tuple]:
        """[(Version, version_key, requires_python, has_files, all_yanked)]."""
        data = self.project(name)
        out: list[tuple] = []
        for key, files in (data.get("releases") or {}).items():
            version = parse_version(key)
            if version is None:
                continue
            usable = [f for f in files if not f.get("yanked")]
            if not files:
                continue
            requires_python = None
            for f in files:
                if f.get("requires_python"):
                    requires_python = f["requires_python"]
                    break
            out.append((version, key, requires_python, bool(usable), not usable))
        out.sort(key=lambda item: item[0], reverse=True)
        return out

    # -- API ---------------------------------------------------------------

    def _fetch_json(self, url: str) -> dict:
        cache = self.cache_dir / (
            "api-" + hashlib.sha256(url.encode()).hexdigest()[:32] + ".json"
        )
        if cache.is_file():
            try:
                return json.loads(cache.read_text(encoding="utf-8"))
            except json.JSONDecodeError:
                cache.unlink(missing_ok=True)
        try:
            with urllib.request.urlopen(url, timeout=API_TIMEOUT) as response:
                data = json.loads(response.read().decode("utf-8"))
        except urllib.error.HTTPError as exc:
            if exc.code == 404:
                raise PyPIError(f"PyPI project not found: {url}") from exc
            raise PyPIError(f"PyPI request failed ({exc.code}): {url}") from exc
        except (urllib.error.URLError, TimeoutError) as exc:
            raise PyPIError(f"PyPI request failed: {url}: {exc}") from exc
        cache.write_text(json.dumps(data), encoding="utf-8")
        return data

    def project(self, name: str) -> dict:
        return self._fetch_json(f"{self.index}/pypi/{canonical_name(name)}/json")

    def release(self, name: str, version: str) -> dict:
        return self._fetch_json(
            f"{self.index}/pypi/{canonical_name(name)}/{version}/json"
        )

    # -- release selection ---------------------------------------------------

    def select_release(
        self, name: str, version: str | None = None, python_version: str | None = None
    ) -> Release:
        """Latest compatible release for *name*.

        Walks published releases (newest first), skipping pre-releases and
        yanked-only releases unless an exact version was requested, and
        returns the first whose requires_python accepts *python_version*
        and that has downloadable files.
        """
        wanted = parse_version(version) if version else None
        if version is not None and wanted is None:
            raise PyPIError(f"Unsupported version string: {version!r}")
        if python_version and parse_version(python_version) is None:
            raise PyPIError(f"Unsupported python version {python_version!r}")
        py = parse_version(python_version) if python_version else None
        skipped: list[str] = []
        for candidate, key, requires_python, has_files, _ in self.versions(name):
            if wanted is not None and candidate != wanted:
                continue
            if version is None and candidate.is_prerelease:
                continue
            if not has_files:
                skipped.append(f"{key}: no downloadable files")
                continue
            if requires_python and py is not None:
                specs = parse_specifier_set(requires_python)
                verdict = satisfies(py, specs) if specs is not None else None
                if verdict is not True:
                    skipped.append(
                        f"{key}: requires_python {requires_python} "
                        f"excludes python {python_version}"
                    )
                    continue
            return release_from_api(self.release(name, key))
        raise PyPIError(
            f"No compatible release found for {name}"
            + (f"=={version}" if version else "")
            + (f" ({'; '.join(skipped)})" if skipped else " (no usable files).")
        )

    # -- downloads -----------------------------------------------------------

    def download(self, file: ReleaseFile, dest_dir: Path) -> Path:
        """Download *file* verifying its SHA-256; returns the local path."""
        dest_dir.mkdir(parents=True, exist_ok=True)
        dest = dest_dir / file.filename
        expected = file.sha256
        if dest.is_file() and _sha256_of(dest) == expected:
            return dest
        try:
            with urllib.request.urlopen(file.url, timeout=API_TIMEOUT) as response:
                payload = response.read()
        except (urllib.error.URLError, TimeoutError) as exc:
            raise PyPIError(f"Download failed: {file.url}: {exc}") from exc
        digest = hashlib.sha256(payload).hexdigest()
        if digest != expected:
            raise PyPIError(
                f"SHA-256 mismatch for {file.filename}: expected {expected}, "
                f"got {digest} — artifact rejected."
            )
        dest.write_bytes(payload)
        return dest


def _sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def release_from_api(data: dict) -> Release:
    """Build a Release from a PyPI JSON API payload (top-level form)."""
    info = data.get("info") or {}
    name = info.get("name") or ""
    if not name:
        raise PyPIError("PyPI payload has no project name.")
    version = info.get("version") or ""
    if not version:
        raise PyPIError(f"PyPI project {name} has no releases.")
    files = []
    for entry in data.get("urls") or []:
        if entry.get("yanked"):
            continue
        digest = (entry.get("digests") or {}).get("sha256")
        if not digest:
            raise PyPIError(
                f"PyPI file {entry.get('filename')!r} has no SHA-256 digest."
            )
        files.append(ReleaseFile(
            filename=entry["filename"],
            url=entry["url"],
            packagetype=entry.get("packagetype", ""),
            sha256=digest,
            size=int(entry.get("size") or 0),
            requires_python=entry.get("requires_python"),
        ))
    return Release(
        name=name,
        version=version,
        requires_python=info.get("requires_python"),
        files=tuple(files),
        requires_dist=tuple(info.get("requires_dist") or ()),
        summary=info.get("summary") or "",
        license=info.get("license") or None,
        homepage=(info.get("project_urls") or {}).get("Homepage")
        or (info.get("home_page") or None),
    )
