import ast
from pathlib import Path

from mzpy.imports import (
    extract_imports,
    resolve_module_imports,
)

EXAMPLES = Path(__file__).parent.parent / "examples"


def _resolve(source: str, module: str, known: set[str], roots: set[str] | None = None,
             is_package: bool = False):
    tree = ast.parse(source)
    refs = extract_imports(tree)
    return resolve_module_imports(module, refs, frozenset(known),
                                  frozenset(roots or known), is_package)


def test_extract_import_positions() -> None:
    source = (
        "import os\n"
        "def f():\n"
        "    from . import sibling\n"
        "    import a.b.c as abc\n"
        "from ..pkg import thing, other\n"
    )
    refs = extract_imports(ast.parse(source))
    assert [(ref.kind, ref.module, ref.level) for ref in refs] == [
        ("import", "os", 0),
        ("from", None, 1),
        ("import", "a.b.c", 0),
        ("from", "pkg", 2),
    ]
    assert refs[3].names == ("thing", "other")


def test_relative_import_level_one() -> None:
    # The base ("pkg.sub") is the importing module's own ancestor, so only
    # the named sibling module becomes a dependency edge.
    result = _resolve("from . import helper\n", "pkg.sub.mod",
                      {"pkg.sub.helper", "pkg.sub"})
    assert list(result.internal) == ["pkg.sub.helper"]
    assert result.errors == ()


def test_relative_import_level_two() -> None:
    result = _resolve("from ..math import fast\n", "pkg.sub.mod",
                      {"pkg.math", "pkg.math.fast"})
    assert "pkg.math" in result.internal
    assert "pkg.math.fast" in result.internal


def test_relative_import_beyond_top_level_is_error() -> None:
    result = _resolve("from .. import x\n", "pkg.mod", {"pkg"})
    assert result.errors and "beyond" in result.errors[0]


def test_relative_import_in_top_level_module_is_error() -> None:
    result = _resolve("from . import x\n", "core", {"core"})
    assert result.errors


def test_absolute_import_edges_to_named_module() -> None:
    # `import a.b.c` records the named module; ancestors initialize
    # implicitly before it and are not separate edges.
    result = _resolve("import pkg.sub.deep\n", "other.mod",
                      {"pkg", "pkg.sub", "pkg.sub.deep"})
    assert list(result.internal) == ["pkg.sub.deep"]


def test_own_ancestor_import_adds_no_edge() -> None:
    result = _resolve("import pkg\n", "pkg.sub.mod", {"pkg", "pkg.sub", "pkg.sub.mod"})
    assert list(result.internal) == []
    assert result.errors == ()


def test_from_import_resolves_submodule_name() -> None:
    result = _resolve("from pkg.math import fast\n", "pkg.main",
                      {"pkg", "pkg.math", "pkg.math.fast"})
    assert "pkg.math.fast" in result.internal
    assert "pkg.math" in result.internal


def test_from_import_star_only_targets_base() -> None:
    result = _resolve("from pkg.math import *\n", "pkg.main",
                      {"pkg", "pkg.math", "pkg.math.fast"})
    assert list(result.internal) == ["pkg.math"]


def test_broken_internal_import_reported() -> None:
    result = _resolve("import pkg.missing\n", "pkg.main", {"pkg"})
    assert result.errors and "does not match" in result.errors[0]
    assert result.internal == ()


def test_external_stdlib_and_third_party() -> None:
    result = _resolve("import math\nimport requests\n", "pkg.main", {"pkg"})
    assert list(result.external) == [("math", "stdlib"), ("requests", "third-party")]


def test_external_from_import_uses_top_level_name() -> None:
    result = _resolve("from os import path\n", "pkg", {"pkg"})
    assert list(result.external) == [("os", "stdlib")]


def test_example_package_resolution() -> None:
    from mzpy.packages import discover

    package = discover(EXAMPLES / "mypackage")
    known = package.module_names | package.namespace_packages
    roots = {"mypackage"}
    source = (EXAMPLES / "mypackage" / "main.py").read_text(encoding="utf-8")
    result = _resolve(source, "mypackage.main", known, roots)
    assert list(result.internal) == [
        "mypackage.math",
        "mypackage.math.fast",
        "mypackage.utils.helper",
    ]
    assert list(result.external) == [("math", "stdlib")]


def test_symbol_import_from_internal_module_is_not_an_error() -> None:
    # mypackage/__init__.py style: "mypackage" is a package, so ".math.fast"
    # anchors at itself.
    result = _resolve("from .math.fast import fast_add\n", "mypackage",
                      {"mypackage", "mypackage.math", "mypackage.math.fast"},
                      is_package=True)
    assert list(result.internal) == ["mypackage.math.fast"]
    assert result.errors == ()


def test_relative_import_in_package_init_anchors_at_itself() -> None:
    result = _resolve("from . import helper\n", "mypackage.math",
                      {"mypackage.math.helper"}, is_package=True)
    assert list(result.internal) == ["mypackage.math.helper"]
    assert result.errors == ()
