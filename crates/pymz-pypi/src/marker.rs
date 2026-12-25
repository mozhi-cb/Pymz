//! Environment markers (PEP 508 subset), ported from the Python
//! `markers.py` evaluation semantics: term comparison with version-aware
//! ordering, `in`/`not in` membership, parenthesized groups, and
//! `and`/`or` with `and` binding tighter. Undecidable or unsupported
//! markers evaluate to "keep the dependency" (conservative, exactly like
//! the Python reference).

use std::collections::BTreeMap;

use crate::version::parse_version;

/// Marker environment for a target.
pub fn target_environment(python_version: &str, target_name: &str) -> BTreeMap<String, String> {
    let (system, machine) = match target_name {
        "android-arm64" => ("Android".to_string(), "aarch64".to_string()),
        _ => ("Linux".to_string(), "aarch64".to_string()),
    };
    let python_full_version = format!("{python_version}.0");
    let mut env = BTreeMap::new();
    env.insert("python_version".to_string(), python_version.to_string());
    env.insert("python_full_version".to_string(), python_full_version);
    env.insert("sys_platform".to_string(), "linux".to_string());
    env.insert("platform_system".to_string(), system);
    env.insert("platform_machine".to_string(), machine);
    env.insert("os_name".to_string(), "posix".to_string());
    env.insert("implementation_name".to_string(), "cpython".to_string());
    env.insert("platform_python_implementation".to_string(), "CPython".to_string());
    env.insert("platform_release".to_string(), "".to_string());
    env.insert("platform_version".to_string(), "".to_string());
    env.insert("extra".to_string(), "".to_string());
    env
}

// ------------------------------------------------------------ parsing

/// One marker term: `variable op quoted-value`.
#[derive(Debug, Clone)]
struct Term {
    var: String,
    op: String,
    value: String,
}

/// A parsed marker: a chain of items joined by and/or, `and` binding
/// tighter than `or` (PEP 508). An item is a term or a parenthesized
/// group.
#[derive(Debug, Clone)]
struct Node {
    /// (item, joiner to the next item; the last joiner is unused).
    items: Vec<(Item, Join)>,
}

#[derive(Debug, Clone)]
enum Item {
    Term(Term),
    Group(Box<Node>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Join {
    And,
    Or,
}

const OPERATORS: [&str; 10] = [
    "not in", "===", "==", "!=", "~=", ">=", "<=", ">", "<", "in",
];

/// Parse one term (`var op "value"`); quotes are stripped from the value.
fn parse_term(text: &str) -> Option<Term> {
    for operator in OPERATORS {
        if let Some(position) = text.find(operator) {
            let var = text[..position].trim();
            let raw_value = text[position + operator.len()..].trim();
            let mut chars = var.chars();
            let first = chars.next()?;
            if !(first.is_ascii_alphabetic() || first == '_') {
                return None;
            }
            if !var
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
            {
                return None;
            }
            // The value must be exactly one quoted literal; a "value"
            // spanning several quoted segments (unbalanced group text)
            // is not a term.
            let value = raw_value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .filter(|v| !v.contains('"'))
                .or_else(|| {
                    raw_value
                        .strip_prefix('\'')
                        .and_then(|v| v.strip_suffix('\''))
                        .filter(|v| !v.contains('\''))
                })?;
            return Some(Term {
                var: var.to_string(),
                op: operator.to_string(),
                value: value.to_string(),
            });
        }
    }
    None
}

/// Strip balanced wrapping parentheses; None when unbalanced.
fn strip_outer_parens(text: &str) -> Option<&str> {
    let mut work = text.trim();
    while let Some(body) = work.strip_prefix('(').filter(|_| work.ends_with(')')) {
        // Verify the opening paren matches the FINAL closing paren.
        let mut depth = 0i32;
        let mut wraps = false;
        for (index, character) in work.char_indices() {
            match character {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        wraps = index == work.len() - 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        if !wraps {
            break;
        }
        work = body.trim();
    }
    Some(work)
}

/// Split on top-level ` and ` / ` or ` outside quotes and parentheses.
/// Returns `(term, joiner-to-next)` pairs (the final joiner is unused),
/// or None on malformed input.
fn split_terms(text: &str) -> Option<Vec<(String, Join)>> {
    let mut terms: Vec<(String, Join)> = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        let character = bytes[index] as char;
        if let Some(q) = quote {
            if character == q {
                quote = None;
            }
            index += 1;
            continue;
        }
        if character == '"' || character == '\'' {
            quote = Some(character);
            index += 1;
            continue;
        }
        if character == '(' {
            depth += 1;
        } else if character == ')' {
            depth -= 1;
            if depth < 0 {
                return None;
            }
        } else if (character == ' ' || character == '\t') && depth == 0 {
            let mut matched = false;
            for (keyword, join) in [("and", Join::And), ("or", Join::Or)] {
                let keyword_start = index + 1;
                let keyword_end = keyword_start + keyword.len();
                if text.len() >= keyword_end + 1
                    && &text[keyword_start..keyword_end] == keyword
                    && (text.as_bytes()[keyword_end] == b' ' || text.as_bytes()[keyword_end] == b'\t')
                {
                    let term = text[start..index].trim();
                    if term.is_empty() {
                        return None;
                    }
                    terms.push((term.to_string(), join));
                    index = keyword_end + 1;
                    start = index;
                    matched = true;
                    break;
                }
            }
            if matched {
                continue; // do not skip the first character of the next term
            }
        }
        index += 1;
    }
    if depth != 0 || quote.is_some() {
        return None;
    }
    let tail = text[start..].trim();
    if tail.is_empty() {
        return None;
    }
    terms.push((tail.to_string(), Join::And));
    Some(terms)
}

/// Parse a marker expression; None when the syntax is unsupported.
fn parse_node(text: &str) -> Option<Node> {
    let work = strip_outer_parens(text)?;
    if work.is_empty() {
        return None;
    }
    let parts = split_terms(work)?;
    let mut items: Vec<(Item, Join)> = Vec::with_capacity(parts.len());
    for (term_text, join) in parts {
        let inner = strip_outer_parens(&term_text)?;
        if inner.is_empty() {
            return None;
        }
        if let Some(term) = parse_term(inner) {
            items.push((Item::Term(term), join));
            continue;
        }
        if inner == term_text.as_str() {
            // Neither a term nor a parenthesized group: unsupported.
            eprintln!("parse_node TRACE equal-reject part={term_text:?}");
            return None;
        }
        let group = match parse_node(inner) {
            Some(node) => node,
            None => {
                eprintln!(
                    "parse_node TRACE text={text:?} part={term_text:?} inner={inner:?} -> group None"
                );
                return None;
            }
        };
        items.push((Item::Group(Box::new(group)), join));
    }
    if items.is_empty() {
        return None;
    }
    Some(Node { items })
}

// ---------------------------------------------------------- evaluation

/// Evaluate a comparison; None when undecidable.
fn plain_compare(actual: &str, op: &str, value: &str) -> Option<bool> {
    if op == "~=" {
        return None;
    }
    let version_actual = parse_version(actual);
    let version_value = parse_version(value);
    let ordered = match (version_actual, version_value) {
        (Some(a), Some(b)) => a.cmp(&b),
        _ => actual.cmp(value),
    };
    use std::cmp::Ordering::*;
    Some(match op {
        "==" => ordered == Equal,
        "!=" => ordered != Equal,
        "<=" => ordered != Greater,
        ">=" => ordered != Less,
        "<" => ordered == Less,
        ">" => ordered == Greater,
        _ => return None,
    })
}

impl Term {
    fn evaluate(&self, env: &BTreeMap<String, String>) -> Option<bool> {
        let actual = env.get(&self.var)?;
        match self.op.as_str() {
            "in" => Some(self.value.contains(actual.as_str()) || actual.split_whitespace().any(|word| word == self.value)),
            "not in" => Some(!(self.value.contains(actual.as_str()) || actual.split_whitespace().any(|word| word == self.value))),
            "===" => Some(actual == &self.value),
            "~=" => None,
            "==" | "!=" | "<=" | ">=" | "<" | ">" => {
                plain_compare(actual, &self.op, &self.value)
            }
            _ => None,
        }
    }
}

impl Node {
    /// Evaluate with and/or precedence (`and` binds tighter). None when
    /// any term is undecidable.
    fn evaluate(&self, env: &BTreeMap<String, String>) -> Option<bool> {
        // (item value, joiner to next)
        let mut values: Vec<(bool, Join)> = Vec::with_capacity(self.items.len());
        for (item, join) in &self.items {
            let value = match item {
                Item::Term(term) => term.evaluate(env)?,
                Item::Group(group) => group.evaluate(env)?,
            };
            values.push((value, *join));
        }
        // Split into or-separated and-groups.
        let mut groups: Vec<Vec<bool>> = vec![Vec::new()];
        for (value, join) in values {
            groups.last_mut()?.push(value);
            if join == Join::Or {
                groups.push(Vec::new());
            }
        }
        let tail = groups.last()?;
        if tail.is_empty() {
            return None; // trailing "or": invalid chain
        }
        Some(groups.iter().any(|group| group.iter().all(|value| *value)))
    }
}

/// Evaluate a marker against an environment. Unsupported syntax or
/// undecidable terms evaluate to `true` — the requirement is kept
/// (conservative, matching the Python reference).
pub fn evaluate_marker(marker: &str, env: &BTreeMap<String, String>) -> bool {
    match parse_node(marker) {
        None => true,
        Some(node) => node.evaluate(env).unwrap_or(true),
    }
}

/// Requirement activity gate mirroring the Python `_active`: a marker
/// passes with `extra == ""`, or with any of the requested extras.
pub fn requirement_active(
    marker: Option<&str>,
    env: &BTreeMap<String, String>,
    extras: &[String],
) -> bool {
    let Some(marker) = marker else {
        return true;
    };
    let mut base = env.clone();
    base.insert("extra".to_string(), String::new());
    if evaluate_marker(marker, &base) {
        return true;
    }
    extras.iter().any(|extra| {
        let mut with_extra = env.clone();
        with_extra.insert("extra".to_string(), extra.clone());
        evaluate_marker(marker, &with_extra)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> BTreeMap<String, String> {
        target_environment("3.11", "linux-aarch64")
    }

    #[test]
    fn simple_comparisons() {
        let env = env();
        assert!(evaluate_marker("python_version >= '3.6'", &env));
        assert!(!evaluate_marker("python_version < '3'", &env));
        assert!(evaluate_marker("sys_platform == 'linux'", &env));
        assert!(evaluate_marker("platform_machine == 'aarch64'", &env));
        assert!(evaluate_marker("os_name == 'posix'", &env));
    }

    #[test]
    fn and_or_composition() {
        let env = env();
        assert!(evaluate_marker(
            "python_version >= '3.6' and sys_platform == 'linux'",
            &env
        ));
        assert!(evaluate_marker(
            "sys_platform == 'windows' or python_version >= '3'",
            &env
        ));
        assert!(!evaluate_marker(
            "sys_platform == 'windows' and python_version >= '3'",
            &env
        ));
    }

    #[test]
    fn membership() {
        let env = env();
        assert!(evaluate_marker("'linux' in sys_platform", &env));
        assert!(evaluate_marker("'win' not in sys_platform", &env));
    }

    #[test]
    fn parenthesized_groups() {
        let env = env();
        let marker =
            "(os_name == \"nt\" and implementation_name != \"pypy\") and extra == \"dev\"";
        let parsed = parse_node(marker);
        let evaluated = parsed.as_ref().and_then(|node| node.evaluate(&env));
        let group_text = "os_name == \"nt\" and implementation_name != \"pypy\"";
        let group_paren = "(os_name == \"nt\" and implementation_name != \"pypy\")";
        let parts = split_terms(marker);
        let stripped_parts: Option<Vec<Option<String>>> = parts
            .clone()
            .map(|list| {
                list.iter()
                    .map(|(term, _)| strip_outer_parens(term).map(str::to_string))
                    .collect()
            });
        assert!(
            !evaluate_marker(marker, &env),
            "debug: parsed={parsed:?} evaluated={evaluated:?} \
             top_strip={:?} parts={parts:?} stripped={stripped_parts:?} \
             group_term={:?} group_node={:?} group_paren_strip={:?}",
            strip_outer_parens(marker),
            parse_term(group_text),
            parse_node(group_text),
            strip_outer_parens(group_paren),
        );
        assert!(evaluate_marker(
            "(os_name == \"posix\" or sys_platform == \"win32\") and python_version >= \"3\"",
            &env
        ));
        assert!(!evaluate_marker(
            "(os_name == \"nt\" or sys_platform == \"win32\") and python_version >= \"3\"",
            &env
        ));
        assert!(!evaluate_marker(
            "((os_name == \"nt\" or sys_platform == \"win32\") and extra == \"dev\")",
            &env
        ));
    }

    #[test]
    fn precedence_and_binds_tighter() {
        let env = env();
        assert!(evaluate_marker(
            "os_name == \"windows\" or os_name == \"posix\" and python_version >= \"3\"",
            &env
        ));
        assert!(!evaluate_marker(
            "os_name == \"windows\" or os_name == \"nt\" and python_version >= \"3\"",
            &env
        ));
    }

    #[test]
    fn unparseable_and_unknown_fail_open() {
        let env = env();
        // Unsupported syntax keeps the requirement (conservative).
        assert!(evaluate_marker("garbage", &env));
        assert!(evaluate_marker("(a", &env));
        // Unknown variables are undecidable, which also keeps it.
        assert!(evaluate_marker("mystery_var == 'x'", &env));
        // ~= on plain strings is undecidable: kept.
        assert!(evaluate_marker("platform_release ~= '5'", &env));
    }

    #[test]
    fn requirement_activity_gate() {
        let env = env();
        assert!(requirement_active(None, &env, &[]));
        assert!(!requirement_active(Some("extra == \"gui\""), &env, &[]));
        assert!(requirement_active(
            Some("extra == \"gui\""),
            &env,
            &["gui".to_string()]
        ));
        assert!(requirement_active(
            Some("python_full_version >= \"3.13\" or extra == \"gui\""),
            &env,
            &["gui".to_string()]
        ));
        assert!(!requirement_active(
            Some("python_full_version >= \"3.13\" or extra == \"gui\""),
            &env,
            &[]
        ));
    }
}
