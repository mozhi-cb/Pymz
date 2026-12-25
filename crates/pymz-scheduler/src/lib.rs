//! Dependency graph and bounded parallel execution.
//!
//! The graph port is behavior-identical to the Python `graph.py`:
//! Tarjan SCC for cycle detection, cycle tracing from the
//! alphabetically-smallest member, and Kahn's algorithm with a sorted
//! ready set for a deterministic dependencies-first order (cycle
//! members appended alphabetically at the end).

use std::collections::BTreeMap;
use std::collections::BTreeSet;

/// Dependency graph with a deterministic build order.
#[derive(Debug, Clone)]
pub struct DependencyGraph {
    pub modules: Vec<String>,
    /// module -> sorted unique import targets (edges).
    pub edges: BTreeMap<String, Vec<String>>,
    /// Dependencies-first deterministic order.
    pub order: Vec<String>,
    /// Circular imports (each a -> b -> ... -> a chain).
    pub cycles: Vec<Vec<String>>,
}

fn tarjan_sccs(nodes: &[String], edges: &BTreeMap<String, Vec<String>>) -> Vec<Vec<String>> {
    // Iterative Tarjan to avoid deep recursion on large graphs.
    #[derive(Clone)]
    struct Frame {
        node: usize,
        edge_index: usize,
    }
    let index_of: BTreeMap<&str, usize> = nodes.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
    let adjacency: Vec<Vec<usize>> = nodes
        .iter()
        .map(|node| {
            edges
                .get(node)
                .map(|targets| {
                    targets
                        .iter()
                        .filter_map(|target| index_of.get(target.as_str()).copied())
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect();

    let mut index: Vec<Option<usize>> = vec![None; nodes.len()];
    let mut low: Vec<usize> = vec![0; nodes.len()];
    let mut on_stack: Vec<bool> = vec![false; nodes.len()];
    let mut stack: Vec<usize> = Vec::new();
    let mut components: Vec<Vec<usize>> = Vec::new();
    let mut counter = 0usize;

    for start in 0..nodes.len() {
        if index[start].is_some() {
            continue;
        }
        let mut frames: Vec<Frame> = vec![Frame { node: start, edge_index: 0 }];
        while let Some(mut frame) = frames.pop() {
            let node = frame.node;
            if frame.edge_index == 0 {
                index[node] = Some(counter);
                low[node] = counter;
                counter += 1;
                stack.push(node);
                on_stack[node] = true;
            }
            let mut recursed = false;
            while frame.edge_index < adjacency[node].len() {
                let next = adjacency[node][frame.edge_index];
                frame.edge_index += 1;
                if index[next].is_none() {
                    frames.push(frame.clone());
                    frames.push(Frame { node: next, edge_index: 0 });
                    recursed = true;
                    break;
                } else if on_stack[next] {
                    low[node] = low[node].min(index[next].unwrap());
                }
            }
            if recursed {
                continue;
            }
            // Node finished: update parent's low link, pop SCC if root.
            if low[node] == index[node].unwrap() {
                let mut component = Vec::new();
                while let Some(member) = stack.pop() {
                    on_stack[member] = false;
                    component.push(member);
                    if member == node {
                        break;
                    }
                }
                component.sort();
                components.push(component);
            }
            if let Some(parent_frame) = frames.last_mut() {
                let parent = parent_frame.node;
                low[parent] = low[parent].min(low[node]);
            }
        }
    }
    components
        .into_iter()
        .map(|component| component.into_iter().map(|i| nodes[i].clone()).collect())
        .collect()
}

fn trace_cycle(start: &str, edges: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    // Deterministic DFS following sorted edges until start repeats.
    let mut path: Vec<String> = vec![start.to_string()];
    let mut visited: BTreeSet<String> = BTreeSet::new();
    visited.insert(start.to_string());
    let mut current = start.to_string();
    loop {
        let next: Option<String> = edges
            .get(&current)
            .and_then(|targets| {
                targets
                    .iter()
                    .find(|target| path.first().map(|first| *first == **target).unwrap_or(false))
                    .cloned()
            })
            .or_else(|| {
                edges
                    .get(&current)
                    .and_then(|targets| {
                        targets
                            .iter()
                            .find(|target| !visited.contains(*target))
                            .cloned()
                    })
            });
        match next {
            Some(next) => {
                if next == start {
                    path.push(start.to_string());
                    return path;
                }
                visited.insert(next.clone());
                path.push(next.clone());
                current = next;
                if path.len() > edges.len() + 2 {
                    path.push(start.to_string());
                    return path;
                }
            }
            None => {
                // No continuation: return the walked path.
                return path;
            }
        }
    }
}

/// Build the dependency graph from `{module: [imports...]}` edges.
pub fn build_graph(edges_by_module: &BTreeMap<String, Vec<String>>) -> DependencyGraph {
    let nodes: Vec<String> = edges_by_module.keys().cloned().collect();
    let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for node in &nodes {
        let mut targets: BTreeSet<String> = BTreeSet::new();
        if let Some(list) = edges_by_module.get(node) {
            for target in list {
                targets.insert(target.clone());
            }
        }
        edges.insert(node.clone(), targets.into_iter().collect());
    }

    let sccs = tarjan_sccs(&nodes, &edges);
    let mut cycles: Vec<Vec<String>> = Vec::new();
    for component in &sccs {
        if component.len() > 1 {
            cycles.push(trace_cycle(&component[0], &edges));
        } else if let Some(self_edge) = edges.get(&component[0]) {
            if self_edge.iter().any(|target| target == &component[0]) {
                cycles.push(vec![component[0].clone(), component[0].clone()]);
            }
        }
    }
    cycles.sort();

    // Kahn's algorithm with a sorted ready set.
    let node_set: BTreeSet<&str> = nodes.iter().map(String::as_str).collect();
    let mut remaining: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for node in &nodes {
        let mut targets: BTreeSet<&str> = BTreeSet::new();
        if let Some(list) = edges.get(node) {
            for target in list {
                if node_set.contains(target.as_str()) && target != node {
                    targets.insert(target.as_str());
                }
            }
        }
        remaining.insert(node.as_str(), targets);
    }
    let mut dependents: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for node in &nodes {
        dependents.insert(node.as_str(), BTreeSet::new());
    }
    for (node, targets) in &remaining {
        for target in targets {
            dependents.entry(target).or_default().insert(node);
        }
    }

    let mut ready: BTreeSet<String> = remaining
        .iter()
        .filter(|(_, targets)| targets.is_empty())
        .map(|(node, _)| node.to_string())
        .collect();
    let mut done: BTreeSet<String> = BTreeSet::new();
    let mut order: Vec<String> = Vec::new();
    while let Some(node) = ready.iter().next().cloned() {
        ready.remove(&node);
        if done.contains(&node) {
            continue;
        }
        done.insert(node.clone());
        order.push(node.clone());
        let mut newly_ready: Vec<String> = Vec::new();
        if let Some(dependent_set) = dependents.get(node.as_str()) {
            for dependent in dependent_set {
                if let Some(targets) = remaining.get_mut(dependent) {
                    targets.remove(node.as_str());
                    if targets.is_empty() && !done.contains(*dependent) {
                        newly_ready.push(dependent.to_string());
                    }
                }
            }
        }
        for item in newly_ready {
            ready.insert(item);
        }
    }
    for node in &nodes {
        if !done.contains(node) {
            order.push(node.clone());
        }
    }

    DependencyGraph {
        modules: nodes,
        edges,
        order,
        cycles,
    }
}

/// Run `jobs` worker threads over per-index work closures. Results are
/// collected **in task order** (not completion order), so parallel and
/// sequential runs produce identical output. A failing task does not
/// stop the others; the first error (in task order) is returned.
pub fn run_parallel<T, F>(tasks: usize, jobs: usize, work: F) -> Result<Vec<T>, String>
where
    T: Send,
    F: Fn(usize) -> Result<T, String> + Sync,
{
    if tasks == 0 {
        return Ok(Vec::new());
    }
    let jobs = jobs.max(1).min(tasks);
    if jobs == 1 {
        let mut results = Vec::with_capacity(tasks);
        for index in 0..tasks {
            results.push(work(index)?);
        }
        return Ok(results);
    }
    let next = std::sync::Mutex::new(0usize);
    let slots: Vec<std::sync::Mutex<Option<Result<T, String>>>> =
        (0..tasks).map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            scope.spawn(|| loop {
                let index = {
                    let mut guard = next.lock().expect("scheduler lock poisoned");
                    let current = *guard;
                    *guard += 1;
                    current
                };
                if index >= tasks {
                    break;
                }
                let outcome = work(index);
                *slots[index].lock().expect("slot lock poisoned") = Some(outcome);
            });
        }
    });
    let mut results = Vec::with_capacity(tasks);
    for slot in &slots {
        match slot.lock().expect("slot lock poisoned").take() {
            Some(result) => results.push(result?),
            None => return Err("scheduler task was not executed".to_string()),
        }
    }
    Ok(results)
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    fn graph_from(pairs: &[(&str, &[&str])]) -> DependencyGraph {
        let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (module, targets) in pairs {
            edges.insert(
                module.to_string(),
                targets.iter().map(|t| t.to_string()).collect(),
            );
        }
        build_graph(&edges)
    }

    #[test]
    fn dependencies_first_order() {
        // a depends on b, b depends on c
        let graph = graph_from(&[("a", &["b"]), ("b", &["c"]), ("c", &[])]);
        assert_eq!(graph.order, vec!["c", "b", "a"]);
    }

    #[test]
    fn deterministic_tie_break() {
        let graph = graph_from(&[("a", &[]), ("b", &[]), ("c", &["a"])]);
        assert_eq!(graph.order, vec!["a", "b", "c"]);
    }

    #[test]
    fn cycle_detected_and_appended() {
        let graph = graph_from(&[("a", &["b"]), ("b", &["c"]), ("c", &["a"]), ("d", &[])]);
        assert_eq!(graph.order.first().map(String::as_str), Some("d"));
        assert_eq!(graph.cycles.len(), 1);
        // Cycle members keep alphabetical relative position at the end.
        assert_eq!(graph.order, vec!["d", "a", "b", "c"]);
    }

    #[test]
    fn self_import_cycle() {
        let graph = graph_from(&[("solo", &["solo"])]);
        assert_eq!(graph.cycles, vec![vec!["solo".to_string(), "solo".to_string()]]);
    }

    #[test]
    fn ancestor_edges_are_not_a_cycle() {
        // The pipeline drops own-ancestor edges before the graph; here we
        // only verify plain transitive ordering.
        let graph = graph_from(&[("pkg", &["pkg.sub"]), ("pkg.sub", &[])]);
        assert_eq!(graph.order, vec!["pkg.sub", "pkg"]);
        assert!(graph.cycles.is_empty());
    }

    #[test]
    fn parallel_results_in_task_order() {
        let results = run_parallel(20, 4, |index| {
            std::thread::sleep(std::time::Duration::from_micros(50));
            Ok(index * 2)
        })
        .unwrap();
        assert_eq!(results, (0..20).map(|i| i * 2).collect::<Vec<usize>>());
    }

    #[test]
    fn parallel_error_propagates() {
        let result: Result<Vec<usize>, String> =
            run_parallel(5, 2, |index| if index == 3 { Err("boom".to_string()) } else { Ok(index) });
        assert_eq!(result.unwrap_err(), "boom");
    }
}
