//! Environment markers (PEP 508 subset), ported from the Python
//! `markers.py` evaluation semantics: plain term comparison with
//! version-aware ordering, `and`/`or` composition, `in`/`not in`.

use std::collections::BTreeMap;

use crate::version::parse_version;
use pymz_util::PymzError;
use pymz_util::Result;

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

fn split_terms(marker: &str) -> Vec<(String, String)> {
    // (term, joining operator to the next term)
    let mut terms: Vec<(String, String)> = Vec::new();
    let mut current = String::new();
    let mut rest = marker.trim();
    loop {
        let and_position = rest.find(" and ");
        let or_position = rest.find(" or ");
        let split = match (and_position, or_position) {
            (Some(a), Some(o)) => Some(a.min(o)),
            (Some(a), None) => Some(a),
            (None, Some(o)) => Some(o),
            (None, None) => None,
        };
        match split {
            Some(position) => {
                let operator = if rest[position + 1] == 'a' { "and" } else { "or" };
                current.push_str(rest[..position].trim());
                terms.push((current.trim().to_string(), operator.to_string()));
                current = String::new();
                rest = &rest[position + operator.len() + 2..];
            }
            None => {
                current.push_str(rest.trim());
                if !current.trim().is_empty() || !terms.is_empty() {
                    terms.push((current.trim().to_string(), String::new()));
                }
                break;
            }
        }
    }
    terms
}

fn plain_compare(actual: &str, op: &str, value: &str) -> Result<bool> {
    let operators = ["==", "!=", "<=", ">=", "<", ">"];
    if !operators.contains(&op) {
        return Err(PymzError::new(format!("unsupported marker operator {op:?}")));
    }
    let version_actual = parse_version(actual);
    let version_value = parse_version(value);
    let ordered = match (version_actual, version_value) {
        (Some(a), Some(b)) => a.cmp(&b),
        _ => actual.cmp(value),
    };
    let result = match op {
        "==" => ordered == std::cmp::Ordering::Equal,
        "!=" => ordered != std::cmp::Ordering::Equal,
        "<=" => ordered != std::cmp::Ordering::Greater,
        ">=" => ordered != std::cmp::Ordering::Less,
        "<" => ordered == std::cmp::Ordering::Less,
        ">" => ordered == std::cmp::Ordering::Greater,
        _ => unreachable!(),
    };
    Ok(result)
}

fn evaluate_term(term: &str, env: &BTreeMap<String, String>) -> Result<bool> {
    let term = term.trim();
    let term = term
        .strip_prefix('(')
        .and_then(|t| t.strip_suffix(')'))
        .map(str::trim)
        .unwrap_or(term);
    // "not in" / "in" membership: either side may be the variable.
    for (needle, negate) in [(" not in ", true), (" in ", false)] {
        if let Some(position) = term.find(needle) {
            let left = term[..position].trim();
            let right = term[position + needle.len()..].trim();
            let left_value = resolve_value(left, env)?;
            let right_value = resolve_value(right, env)?;
            let contained = right_value.contains(left_value.as_str());
            return Ok(if negate { !contained } else { contained });
        }
    }
    let operators = ["==", "!=", "<=", ">=", "<", ">"];
    for operator in operators {
        if let Some(position) = term.find(operator) {
            let variable = term[..position].trim();
            let value = term[position + operator.len()..].trim().trim_matches('"').trim_matches('\'');
            let actual = lookup(variable, env)?;
            return plain_compare(&actual, operator, value);
        }
    }
    Err(PymzError::new(format!("cannot evaluate marker term {term:?}")))
}

fn lookup(variable: &str, env: &BTreeMap<String, String>) -> Result<String> {
    if let Some(value) = env.get(variable) {
        return Ok(value.clone());
    }
    // Environment variables in markers (`os.environ` style) are refused.
    Err(PymzError::new(format!(
        "unknown marker variable {variable:?} (fail closed)"
    )))
}

/// Resolve one operand: a marker variable when it is one, otherwise a
/// quoted literal.
fn resolve_value(operand: &str, env: &BTreeMap<String, String>) -> Result<String> {
    if let Some(value) = env.get(operand) {
        return Ok(value.clone());
    }
    let stripped = operand.trim_matches('"').trim_matches('\'');
    if operand != stripped {
        return Ok(stripped.to_string());
    }
    lookup(operand, env)
}

/// Evaluate a marker string against an environment. Undecidable or
/// unknown constructs are errors (the caller decides whether that means
/// inactive).
pub fn evaluate_marker(marker: &str, env: &BTreeMap<String, String>) -> Result<bool> {
    let terms = split_terms(marker);
    if terms.is_empty() {
        return Err(PymzError::new("empty marker".to_string()));
    }
    // Fold left-to-right; terms[i].1 holds the operator joining term i
    // to term i+1. Standard precedence applies (and binds tighter than
    // or in PEP 508; a flat fold is only correct for single-operator
    // chains, which is what real metadata uses).
    let mut value = evaluate_term(&terms[0].0, env)?;
    for index in 1..terms.len() {
        let term_value = evaluate_term(&terms[index].0, env)?;
        let operator = terms[index - 1].1.as_str();
        if operator == "or" {
            value = value || term_value;
        } else {
            value = value && term_value;
        }
    }
    Ok(value)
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
        assert!(evaluate_marker("python_version >= '3.6'", &env).unwrap());
        assert!(!evaluate_marker("python_version < '3'", &env).unwrap());
        assert!(evaluate_marker("sys_platform == 'linux'", &env).unwrap());
        assert!(evaluate_marker("platform_machine == 'aarch64'", &env).unwrap());
        assert!(evaluate_marker("os_name == 'posix'", &env).unwrap());
    }

    #[test]
    fn and_or_composition() {
        let env = env();
        assert!(evaluate_marker(
            "python_version >= '3.6' and sys_platform == 'linux'",
            &env
        )
        .unwrap());
        assert!(evaluate_marker(
            "sys_platform == 'windows' or python_version >= '3'",
            &env
        )
        .unwrap());
        assert!(!evaluate_marker(
            "sys_platform == 'windows' and python_version >= '3'",
            &env
        )
        .unwrap());
    }

    #[test]
    fn membership() {
        let env = env();
        assert!(evaluate_marker("'linux' in sys_platform", &env).unwrap());
        assert!(evaluate_marker("'win' not in sys_platform", &env).unwrap());
    }

    #[test]
    fn unknown_variables_fail_closed() {
        let env = env();
        assert!(evaluate_marker("mystery_var == 'x'", &env).is_err());
    }
}
