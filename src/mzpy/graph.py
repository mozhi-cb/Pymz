"""Internal dependency graph with cycle detection and build ordering.

Nodes are dotted module names. An edge A -> B means "A imports B", so B
must be usable before A runs. Cycles are reported with an import chain;
they are warnings for the CPython-extension backend (Python tolerates
carefully written circular imports) but must block a future restricted
native build.
"""

from __future__ import annotations

from dataclasses import dataclass, field


@dataclass(frozen=True)
class DependencyGraph:
    """Import graph over the modules of one package."""

    modules: tuple[str, ...]  # all nodes, sorted
    edges: dict[str, tuple[str, ...]] = field(default_factory=dict)  # module -> imports
    order: tuple[str, ...] = ()  # dependencies-first build order
    cycles: tuple[tuple[str, ...], ...] = ()  # import chains ending where they start

    @property
    def is_acyclic(self) -> bool:
        return not self.cycles


def _tarjan_sccs(nodes: list[str], edges: dict[str, list[str]]) -> list[list[str]]:
    """Tarjan's strongly connected components (iterative)."""
    index: dict[str, int] = {}
    low: dict[str, int] = {}
    on_stack: set[str] = set()
    stack: list[str] = []
    sccs: list[list[str]] = []
    counter = 0

    for root in nodes:
        if root in index:
            continue
        # work stack of (node, next neighbor position)
        work: list[tuple[str, int]] = [(root, 0)]
        while work:
            node, pos = work.pop()
            if pos == 0:
                index[node] = low[node] = counter
                counter += 1
                stack.append(node)
                on_stack.add(node)
            neighbors = edges.get(node, [])
            advanced = False
            while pos < len(neighbors):
                neighbor = neighbors[pos]
                pos += 1
                if neighbor not in index:
                    work.append((node, pos))
                    work.append((neighbor, 0))
                    advanced = True
                    break
                if neighbor in on_stack:
                    low[node] = min(low[node], index[neighbor])
            if advanced:
                continue
            if low[node] == index[node]:
                component: list[str] = []
                while True:
                    member = stack.pop()
                    on_stack.discard(member)
                    component.append(member)
                    if member == node:
                        break
                sccs.append(component)
            if work:
                parent = work[-1][0]
                low[parent] = min(low[parent], low[node])
    return sccs


def _trace_cycle(start: str, edges: dict[str, list[str]]) -> tuple[str, ...]:
    """Shortest import chain start -> ... -> start inside a component."""
    from collections import deque

    queue: deque[tuple[str, tuple[str, ...]]] = deque([(start, (start,))])
    seen: set[str] = {start}
    while queue:
        node, path = queue.popleft()
        for neighbor in edges.get(node, []):
            if neighbor == start:
                return (*path, start)
            if neighbor not in seen:
                seen.add(neighbor)
                queue.append((neighbor, (*path, neighbor)))
    return (start, start)


def build_graph(edges_by_module: dict[str, tuple[str, ...]]) -> DependencyGraph:
    """Build the dependency graph from ``{module: (imports...)}`` mappings.

    The build order is a deterministic topological sort (dependencies
    first, alphabetical tie-break). Modules on a cycle keep their relative
    alphabetical position at the end of the order.
    """
    nodes = sorted(edges_by_module)
    edges = {node: sorted(set(edges_by_module.get(node, ()))) for node in nodes}

    sccs = _tarjan_sccs(nodes, edges)
    cyclic_nodes: set[str] = set()
    cycles: list[tuple[str, ...]] = []
    for component in sccs:
        if len(component) > 1:
            cyclic_nodes.update(component)
            cycles.append(_trace_cycle(min(component), edges))
        elif component[0] in edges.get(component[0], ()):
            cyclic_nodes.add(component[0])
            cycles.append((component[0], component[0]))

    # Kahn's algorithm with a sorted ready set for deterministic output.
    remaining: dict[str, set[str]] = {}
    for node in nodes:
        targets = set(edges.get(node, ())) - {node}
        targets = {target for target in targets if target in edges}
        remaining[node] = targets
    dependents: dict[str, set[str]] = {node: set() for node in nodes}
    for node, targets in remaining.items():
        for target in targets:
            dependents[target].add(node)

    import heapq

    ready = [node for node in nodes if not remaining[node]]
    heapq.heapify(ready)
    queued = set(ready)
    done: set[str] = set()
    order: list[str] = []
    while ready:
        node = heapq.heappop(ready)
        queued.discard(node)
        if node in done:
            continue
        done.add(node)
        order.append(node)
        for dependent in sorted(dependents[node]):
            remaining[dependent].discard(node)
            if not remaining[dependent] and dependent not in queued and dependent not in done:
                heapq.heappush(ready, dependent)
                queued.add(dependent)
    order.extend(sorted(set(nodes) - done))  # cycle members, deterministically

    return DependencyGraph(
        modules=tuple(nodes),
        edges={node: tuple(edges.get(node, ())) for node in nodes},
        order=tuple(order),
        cycles=tuple(sorted(cycles)),
    )
