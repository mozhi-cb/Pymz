"""Version parsing, PEP 440 specifier matching, and environment markers.

A deliberately small, dependency-free implementation of the parts of
PEP 440 / PEP 508 the PyPI pipeline needs: dotted release comparison,
``>= <= > < != == ~=`` specifiers, and environment-marker evaluation for
requirement filtering. It does not implement the full specifications
(e.g. local versions, epoch semantics, arbitrary equality); callers treat
unparseable input as "unknown" and fail closed rather than guess.
"""

from __future__ import annotations

import re
from dataclasses import dataclass

_DOTTED = re.compile(r"[0-9]+(\.[0-9]+)*")


@dataclass(frozen=True)
class Version:
    """A parsed release version like 1.2.3, 2.5.0rc1, 1.0.post2.dev3."""

    release: tuple[int, ...]
    pre: tuple[str, int] | None = None  # ("rc"|"a"|"b", n)
    post: int | None = None
    dev: int | None = None

    @property
    def is_prerelease(self) -> bool:
        return self.pre is not None or self.dev is not None

    def public(self) -> str:
        text = ".".join(str(part) for part in self.release)
        if self.pre:
            label, number = self.pre
            text += f"{label}{number}"
        if self.post is not None:
            text += f".post{self.post}"
        return text

    def _sort_key(self) -> tuple:
        pre_key = (
            (0, 0, 0) if self.pre is None
            else {"a": (0, 1, self.pre[1]), "b": (0, 2, self.pre[1]),
                  "rc": (0, 3, self.pre[1])}[self.pre[0]]
        )
        return (
            self.release,
            pre_key,
            (1, self.post) if self.post is not None else (0, 0),
            (0, self.dev) if self.dev is not None else (1, 0),
        )

    def __lt__(self, other: Version) -> bool:
        return self._sort_key() < other._sort_key()

    def __le__(self, other: Version) -> bool:
        return self._sort_key() <= other._sort_key()

    def __gt__(self, other: Version) -> bool:
        return self._sort_key() > other._sort_key()

    def __ge__(self, other: Version) -> bool:
        return self._sort_key() >= other._sort_key()

    def __eq__(self, other: object) -> bool:
        return isinstance(other, Version) and self._sort_key() == other._sort_key()

    def __hash__(self) -> int:
        return hash(self._sort_key())


_PRE = re.compile(r"^(a|b|rc)([0-9]*)$")
_NUM = re.compile(r"^[0-9]+$")


def parse_version(text: str) -> Version | None:
    """Parse a version string, or None when it is not a simple PEP 440 form."""
    if not text:
        return None
    raw = text.strip().lower().lstrip("v")
    if raw.endswith(".*"):  # prefix matching (not supported, fail honestly)
        return None
    if "!" in raw:  # epochs not supported
        return None
    if "+" in raw:  # local versions ignored for comparison
        raw = raw.split("+", 1)[0]
    dev = post = None
    pre: tuple[str, int] | None = None
    m = re.search(r"\.dev([0-9]+)$", raw)
    if m:
        dev = int(m.group(1))
        raw = raw[: m.start()]
    m = re.search(r"\.post([0-9]+)$", raw)
    if m:
        post = int(m.group(1))
        raw = raw[: m.start()]
    m = re.search(r"(a|b|rc)([0-9]+)$", raw)
    if m:
        pre = (m.group(1), int(m.group(2)))
        raw = raw[: m.start()]
    parts = raw.split(".")
    if not parts or not all(_NUM.match(part) for part in parts):
        return None
    return Version(tuple(int(part) for part in parts), pre, post, dev)


SPEC_RE = re.compile(r"^\s*(===|==|!=|~=|>=|<=|>|<)\s*([^,;\s]+)\s*$")


@dataclass(frozen=True)
class Specifier:
    op: str
    version: str

    def matches(self, candidate: Version) -> bool | None:
        """True/False when decidable; None when the comparison is unsupported."""
        if self.version.endswith(".*"):
            # PEP 440 prefix matching (only == and != use it).
            if self.op not in {"==", "!="}:
                return None
            prefix = parse_version(self.version[:-2])
            if prefix is None:
                return None
            matches_prefix = candidate.release[: len(prefix.release)] == prefix.release
            return matches_prefix if self.op == "==" else not matches_prefix
        target = parse_version(self.version)
        if target is None:
            return None
        if self.op == "~=":
            if not target.release or len(target.release) < 2:
                return None
            floor = target.release
            ceiling = (*floor[:-2], floor[-2] + 1)
            ge_floor = candidate.release >= floor or candidate >= Version(floor)
            below_ceiling = candidate.release < ceiling
            return ge_floor and below_ceiling
        if self.op == "===":
            return candidate.public() == self.version
        if self.op == "==":
            return candidate == target
        if self.op == "!=":
            return candidate != target
        if self.op == ">=":
            return candidate >= target
        if self.op == "<=":
            return candidate <= target
        if self.op == ">":
            return candidate > target
        if self.op == "<":
            return candidate < target
        return None


def parse_specifier_set(text: str | None) -> list[Specifier] | None:
    """Parse a comma-separated specifier set; None means unparseable."""
    if text is None:
        return []
    text = text.strip()
    if not text:
        return []
    specs: list[Specifier] = []
    for chunk in text.split(","):
        chunk = chunk.strip()
        if not chunk:
            continue
        match = SPEC_RE.match(chunk)
        if not match:
            return None
        specs.append(Specifier(match.group(1), match.group(2)))
    return specs


def satisfies(candidate: Version, specs: list[Specifier] | None) -> bool | None:
    """True when *candidate* satisfies every specifier; None when undecidable."""
    if specs is None:
        return None
    results = [spec.matches(candidate) for spec in specs]
    if None in results:
        return None
    return all(results)  # type: ignore[arg-type]


# --------------------------------------------------------------------------
# Environment markers (PEP 508 subset)
# --------------------------------------------------------------------------

def default_environment() -> dict[str, str]:
    """Marker environment for the running interpreter."""
    import platform
    import sys

    machine = platform.machine().lower()
    machine = {"amd64": "x86_64", "arm64": "aarch64"}.get(machine, machine)
    return {
        "python_version": f"{sys.version_info[0]}.{sys.version_info[1]}",
        "python_full_version": platform.python_version(),
        "implementation_name": sys.implementation.name,
        "platform_python_implementation": platform.python_implementation(),
        "sys_platform": sys.platform,
        "platform_system": platform.system(),
        "platform_machine": machine,
        "os_name": os_name_for(sys.platform),
        "extra": "",
    }


def target_environment(base: dict[str, str], target_name: str) -> dict[str, str]:
    """Marker environment overridden for a compile target."""
    env = dict(base)
    if target_name == "linux-aarch64":
        env.update(platform_machine="aarch64", platform_system="Linux",
                   sys_platform="linux", os_name="posix")
    elif target_name == "android-arm64":
        env.update(platform_machine="aarch64", platform_system="Linux",
                   sys_platform="android", os_name="posix")
    return env


def os_name_for(sys_platform: str) -> str:
    if sys_platform.startswith("win"):
        return "nt"
    return "posix"


_MARKER_TERM = re.compile(
    r"^\s*([A-Za-z_][A-Za-z0-9_.]*)\s*(===|==|!=|>=|<=|>|<|~=|in|not in)\s*"
    r"(\"([^\"]*)\"|'([^']*)')\s*$"
)


@dataclass(frozen=True)
class Marker:
    """A parsed environment marker expression (and/or of one or more terms)."""

    # (var, op, value, joiner) — joiner of the first clause is unused.
    clauses: tuple[tuple[str, str, str, str], ...]

    def evaluate(self, env: dict[str, str]) -> bool | None:
        result: bool | None = None
        for var, op, value, joiner in self.clauses:
            term = _evaluate_term(var, op, value, env)
            if term is None:
                return None
            if result is None:
                result = term
            elif joiner == "and":
                result = result and term
            else:
                result = result or term
        return result


def _evaluate_term(var: str, op: str, value: str, env: dict[str, str]) -> bool | None:
    actual = env.get(var)
    if actual is None:
        return None
    if op == "in":
        return value in actual or actual in value.split()
    if op == "not in":
        return not (value in actual or actual in value.split())
    if op == "===":
        return actual == value
    left = parse_version(actual)
    right = parse_version(value)
    if left is not None and right is not None:
        return satisfies(left, [Specifier(op, value)])
    return _plain_compare(actual, op, value)


def _plain_compare(actual: str, op: str, value: str) -> bool | None:
    if op == "~=":
        return None
    compared = (actual > value) - (actual < value)
    if op == "==":
        return compared == 0
    if op == "!=":
        return compared != 0
    if op == "<":
        return compared < 0
    if op == "<=":
        return compared <= 0
    if op == ">":
        return compared > 0
    if op == ">=":
        return compared >= 0
    return None


def parse_marker(text: str | None) -> Marker | None:
    """Parse a marker string into clauses, or None when unsupported.

    Supports flat ``term and/or term`` chains (the common form). Parenthesized
    grouping is not supported: it returns None and callers treat the marker
    as unparsed (kept, flagged) instead of guessing.
    """
    if not text:
        return None
    work = text.strip()
    if "(" in work or ")" in work:
        return None
    clauses: list[tuple[str, str, str, str]] = []
    # split on " and " / " or " while keeping the operator
    pieces = re.split(r"\s+(and|or)\s+", work)
    # pieces: [term, joiner, term, joiner, term, ...]
    pending_joiner = "and"
    for index, piece in enumerate(pieces):
        if index % 2 == 1:  # the joiner before the next term
            pending_joiner = piece
            continue
        match = _MARKER_TERM.match(piece)
        if not match:
            return None
        value = match.group(4) if match.group(4) is not None else match.group(5)
        clauses.append((match.group(1), match.group(2), value, pending_joiner))
    return Marker(tuple(clauses)) if clauses else None


def evaluate_marker(text: str | None, env: dict[str, str]) -> bool:
    """Evaluate a marker; unsupported syntax evaluates True only if it is
    empty, otherwise the requirement is kept (conservative, reported)."""
    if not text:
        return True
    marker = parse_marker(text)
    if marker is None:
        return True  # conservative: keep, and the analyzer flags it as unparsed
    result = marker.evaluate(env)
    return True if result is None else result
