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
    """A parsed environment marker expression (and/or of one or more terms).

    ``clauses`` holds ``(var, op, value, joiner)`` tuples where the joiner
    is the operator joining this clause to the *next* one (the last
    clause's joiner is ``""``). A clause may instead be a nested group:
    ``(marker, "", "", joiner)`` — the value of a parenthesized
    sub-expression. ``and`` binds tighter than ``or`` (PEP 508).
    """

    clauses: tuple[tuple, ...]

    def evaluate(self, env: dict[str, str]) -> bool | None:
        # (term, joiner_to_next); nested groups evaluate recursively.
        terms: list[tuple[bool, str]] = []
        for var, op, value, joiner in self.clauses:
            if isinstance(var, Marker):
                term = var.evaluate(env)
            else:
                term = _evaluate_term(var, op, value, env)
            if term is None:
                return None
            terms.append((bool(term), joiner))
        # Precedence: split into or-separated and-groups.
        groups: list[list[bool]] = [[]]
        for term, joiner in terms:
            groups[-1].append(term)
            if joiner == "or":
                groups.append([])
        if not groups[-1]:
            return None  # trailing "or" — invalid chain
        return any(all(group) for group in groups)


def _strip_outer_parens(text: str) -> str | None:
    """Strip balanced wrapping parentheses; None when unbalanced."""
    work = text.strip()
    while work.startswith("(") and work.endswith(")"):
        depth = 0
        wraps = False
        for index, character in enumerate(work):
            if character == "(":
                depth += 1
            elif character == ")":
                depth -= 1
                if depth == 0:
                    wraps = index == len(work) - 1
                    break
        if not wraps:
            break
        work = work[1:-1].strip()
    return work


def _split_terms(text: str) -> list[tuple[str, str]] | None:
    """Split on top-level `` and `` / `` or `` outside quotes and parens.

    Returns ``(term, joiner_to_next)`` pairs ending with a ``""`` joiner,
    or None when the syntax is malformed.
    """
    terms: list[tuple[str, str]] = []
    depth = 0
    quote: str | None = None
    start = 0
    index = 0
    length = len(text)
    while index < length:
        character = text[index]
        if quote is not None:
            if character == quote:
                quote = None
            index += 1
            continue
        if character in "\"'":
            quote = character
            index += 1
            continue
        if character == "(":
            depth += 1
        elif character == ")":
            depth -= 1
            if depth < 0:
                return None
        elif character in " \t" and depth == 0:
            matched = False
            for keyword in ("and", "or"):
                keyword_start = index + 1
                keyword_end = keyword_start + len(keyword)
                if (
                    text.startswith(keyword, keyword_start)
                    and keyword_end < length
                    and text[keyword_end] in " \t"
                ):
                    term = text[start:index].strip()
                    if not term:
                        return None
                    terms.append((term, keyword))
                    index = keyword_end + 1
                    start = index
                    matched = True
                    break
            if matched:
                continue  # do not skip the first character of the next term
        index += 1
    if depth != 0 or quote is not None:
        return None
    tail = text[start:].strip()
    if not tail:
        return None  # empty term or trailing operator
    terms.append((tail, ""))
    return terms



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

    Supports ``and``/``or`` chains with parenthesized sub-expressions
    (the forms real PyPI metadata uses). Genuinely unsupported syntax
    returns None and callers treat the marker as unparsed.
    """
    if not text:
        return None
    work = _strip_outer_parens(text)
    if work is None or not work:
        return None
    terms = _split_terms(work)
    if terms is None:
        return None
    clauses: list[tuple] = []
    for term_text, joiner in terms:
        inner = _strip_outer_parens(term_text)
        if inner is None or not inner:
            return None
        match = _MARKER_TERM.match(inner)
        if match:
            value = match.group(4) if match.group(4) is not None else match.group(5)
            clauses.append((match.group(1), match.group(2), value, joiner))
            continue
        if inner == term_text:
            return None  # not a term and no parens stripped — no progress
        nested = parse_marker(inner)
        if nested is None:
            return None
        clauses.append((nested, "", "", joiner))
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
