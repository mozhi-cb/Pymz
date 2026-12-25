from pathlib import Path

from mzpy.graph import build_graph
from mzpy.packages import discover

EXAMPLES = Path(__file__).parent.parent / "examples"


def test_dependencies_come_first() -> None:
    graph = build_graph({
        "pkg": ("pkg.math", "pkg.math.fast"),
        "pkg.main": ("pkg", "pkg.math", "pkg.math.fast"),
        "pkg.math": ("pkg.math.fast",),
        "pkg.math.fast": (),
    })
    assert graph.is_acyclic
    order = list(graph.order)
    assert order.index("pkg.math.fast") < order.index("pkg.math")
    assert order.index("pkg.math") < order.index("pkg.main")
    assert order.index("pkg") < order.index("pkg.main")


def test_topological_order_is_deterministic() -> None:
    edges = {"b": ("a",), "c": ("a",), "d": ("b", "c"), "a": ()}
    assert list(build_graph(edges).order) == list(build_graph(edges).order)


def test_two_node_cycle_detected() -> None:
    graph = build_graph({"a": ("b",), "b": ("a",)})
    assert not graph.is_acyclic
    assert len(graph.cycles) == 1
    chain = graph.cycles[0]
    assert chain[0] == chain[-1]
    assert set(chain[:-1]) == {"a", "b"}


def test_three_node_cycle_detected() -> None:
    graph = build_graph({"a": ("b",), "b": ("c",), "c": ("a",)})
    chain = graph.cycles[0]
    assert chain[0] == chain[-1] == "a"
    assert set(chain) == {"a", "b", "c"}


def test_self_import_is_a_cycle() -> None:
    graph = build_graph({"a": ("a",), "b": ("a",)})
    assert graph.cycles == (("a", "a"),)


def test_cycle_members_still_get_an_order() -> None:
    graph = build_graph({"a": ("b",), "b": ("a",), "c": ()})
    assert sorted(graph.order) == ["a", "b", "c"]


def test_edges_are_sorted_and_complete() -> None:
    graph = build_graph({"z": ("a", "b"), "a": (), "b": ()})
    assert graph.edges["z"] == ("a", "b")
    assert graph.modules == ("a", "b", "z")


def test_example_circular_package() -> None:
    package = discover(EXAMPLES / "circular")
    from mzpy.analyzer import parse_file
    from mzpy.imports import extract_imports, resolve_package_imports

    refs = {info.module: extract_imports(parse_file(info.path))
            for info in package.modules}
    known = package.module_names | package.namespace_packages
    is_package = {info.module: info.is_package for info in package.modules}
    resolved = resolve_package_imports(refs, known, {"circular"}, is_package)
    graph = build_graph(
        {name: result.internal for name, result in resolved.items()}
    )
    assert not graph.is_acyclic
    assert len(graph.cycles) == 1
    chain = graph.cycles[0]
    assert set(chain) == {"circular.a", "circular.b", "circular.c"}
    assert chain[0] == chain[-1]
