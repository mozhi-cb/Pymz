"""Import extraction and resolution against a discovered module inventory.

Static resolution never imports or executes source. Absolute and relative
imports are resolved to internal module names where possible; everything
else is classified as an external dependency (standard library or
third-party). ``from package import name`` statements conservatively add
an edge to ``package.name`` as well when such a module exists, because
Python executes the package ``__init__`` and may load the submodule.
"""

from __future__ import annotations

import ast
import sys
from dataclasses import dataclass

STDLIB_MODULES: frozenset[str] = frozenset(getattr(sys, "stdlib_module_names", ()))


@dataclass(frozen=True)
class ImportRef:
    """One import statement occurrence."""

    kind: str  # "import" or "from"
    module: str | None  # dotted module text ("from a.b import c" -> "a.b")
    level: int  # 0 = absolute, 1+ = number of leading dots
    names: tuple[str, ...]  # imported names for "from" imports
    line: int


@dataclass(frozen=True)
class ModuleImports:
    """Resolved imports for one module."""

    module: str
    imports: tuple[ImportRef, ...]
    internal: tuple[str, ...]  # internal dependency module names (sorted)
    external: tuple[tuple[str, str], ...]  # (top-level name, scope) (sorted)
    errors: tuple[str, ...]  # human-readable resolution problems


def extract_imports(tree: ast.Module) -> list[ImportRef]:
    """Collect import statements (including ones nested in functions)."""
    refs: list[ImportRef] = []
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                refs.append(ImportRef(
                    kind="import", module=alias.name, level=0,
                    names=(), line=node.lineno,
                ))
        elif isinstance(node, ast.ImportFrom):
            names = tuple(alias.name for alias in node.names)
            refs.append(ImportRef(
                kind="from", module=node.module, level=node.level,
                names=names, line=node.lineno,
            ))
    refs.sort(key=lambda ref: (ref.line, ref.module or ""))
    return refs


def _parent_package(module: str) -> list[str]:
    parts = module.split(".")
    return parts[:-1] if len(parts) > 1 else []


def _is_ancestor_of(candidate: str, module: str) -> bool:
    """True when *candidate* is a package prefix of *module*.

    Python initializes a module's ancestor packages before the module
    itself, so an import of an own ancestor never adds a dependency edge:
    it cannot participate in a module-level import cycle caused by the
    importing module.
    """
    parts = module.split(".")
    prefixes = {".".join(parts[:i]) for i in range(1, len(parts))}
    return candidate in prefixes


def _resolve_relative_base(
    module: str, level: int, is_package: bool, errors: list[str], line: int
) -> list[str] | None:
    """Parts of the package a relative import refers to, or None on failure.

    Relative imports resolve against the containing package: for a package
    ``__init__`` module that is the module itself, for a plain module it is
    the parent package (Python's ``__package__`` semantics).
    """
    anchor = module.split(".") if is_package else _parent_package(module)
    if level - 1 >= len(anchor):
        errors.append(
            f"line {line}: relative import beyond the top-level package "
            f"({'.' * level} in {module})"
        )
        return None
    return anchor[: len(anchor) - (level - 1)]


def resolve_module_imports(
    module: str,
    refs: list[ImportRef],
    known: frozenset[str],
    package_roots: frozenset[str],
    is_package: bool = False,
) -> ModuleImports:
    """Resolve *refs* from *module* against the *known* module inventory.

    ``package_roots`` are the top-level names owned by the package (and
    single-file roots); an import starting with one of those that does not
    resolve to a known module is reported as a broken internal import
    instead of an external dependency. ``is_package`` marks *module* as a
    package ``__init__`` so relative imports anchor correctly.
    """
    internal: set[str] = set()
    external: dict[str, str] = {}
    errors: list[str] = []
    top_roots = frozenset(package_roots | {module.split(".")[0]})

    def add_target(target: str, line: int) -> None:
        """Resolve a directly-named module target (base or import statement)."""
        # Self-imports are dropped: the module is already in sys.modules
        # (partially initialized) when its own code runs, so the edge is a
        # runtime no-op. Own ancestors are dropped because Python
        # initializes them before this module; recording either would
        # fabricate cycles for the standard "package __init__ imports
        # submodules" pattern.
        if not target or target == module or _is_ancestor_of(target, module):
            return
        if target in known:
            internal.add(target)
            return
        if target.split(".")[0] in top_roots:
            errors.append(
                f"line {line}: import of {target!r} does not match any module "
                f"in the package"
            )
            return
        top = target.split(".")[0]
        external[top] = "stdlib" if top in STDLIB_MODULES else "third-party"

    def add_symbol_candidate(candidate: str) -> None:
        """``from X import n``: n may be a module, a symbol, or injected."""
        if candidate in known and not _is_ancestor_of(candidate, module) and candidate != module:
            internal.add(candidate)

    for ref in refs:
        if ref.kind == "import":
            assert ref.module is not None
            add_target(ref.module, ref.line)
            continue

        # "from ..." imports
        if ref.level > 0:
            base_parts = _resolve_relative_base(
                module, ref.level, is_package, errors, ref.line
            )
            if base_parts is None:
                continue
            base = ".".join(base_parts + ([ref.module] if ref.module else []))
        else:
            if not ref.module:
                errors.append(f"line {ref.line}: import without a module")
                continue
            base = ref.module

        add_target(base, ref.line)
        for name in ref.names:
            if name == "*":
                continue
            # When X is an internal module and X.n is not a known module, n
            # is a symbol defined by X (or injected by its __init__), so
            # this is neither an error nor an external dependency. Only a
            # submodule match adds an edge.
            add_symbol_candidate(f"{base}.{name}" if base else name)

    return ModuleImports(
        module=module,
        imports=tuple(refs),
        internal=tuple(sorted(internal)),
        external=tuple(sorted(external.items())),
        errors=tuple(errors),
    )


def resolve_package_imports(
    modules: dict[str, list[ImportRef]],
    known: frozenset[str],
    package_roots: frozenset[str],
    is_package: dict[str, bool] | None = None,
) -> dict[str, ModuleImports]:
    """Resolve imports for every module in a package (never raises).

    Callers that must fail closed (the builder) inspect ``ModuleImports.errors``
    afterwards; ``mzpy inspect`` reports them without aborting.
    """
    flags = is_package or {}
    return {
        name: resolve_module_imports(
            name, refs, known, package_roots, flags.get(name, False)
        )
        for name, refs in modules.items()
    }
