//! Token-level Python source scanning: imports, top-level definitions,
//! and restricted-subset feature detection.
//!
//! Honest scope: this is a tokenizer-level scanner, not a full Python
//! parser. It extracts exactly what the build pipeline needs — module
//! `import` / `from ... import` statements (at any nesting depth, like
//! the Python AST walk) with line numbers, plus top-level `def`/`class`
//! names — and detects the constructs the restricted subset rejects.
//! Full syntax validation happens later in the pipeline: Cython fails
//! closed on invalid source, so a broken module can never produce a
//! build that silently succeeds.

/// One import statement reference (mirrors the Python `ImportRef`).
#[derive(Debug, Clone, PartialEq)]
pub struct ImportRef {
    /// "import" or "from".
    pub kind: String,
    /// Module path (None for bare relative `from . import x`).
    pub module: Option<String>,
    /// Imported names (`from X import a, b`).
    pub names: Vec<String>,
    /// Relative import level (number of leading dots).
    pub level: usize,
    /// 1-based physical line of the statement start.
    pub line: usize,
}

/// Top-level definitions and scan status for one module.
#[derive(Debug, Clone, Default)]
pub struct ModuleScan {
    pub imports: Vec<ImportRef>,
    pub functions: Vec<String>,
    pub classes: Vec<String>,
    /// False when the scanner found an unterminated string literal (the
    /// only syntax condition detectable at this level).
    pub syntax_valid: bool,
}

/// Restricted-subset feature issue (line, feature, message).
#[derive(Debug, Clone)]
pub struct FeatureIssue {
    pub line: usize,
    pub feature: String,
    pub message: String,
}

/// A logical statement with its starting line and indentation, from
/// source where strings/comments are blanked (structure preserved).
struct Cleaned {
    text: String,
    line: usize,
    indent: usize,
}

/// Blank out string literals and comments while preserving newlines and
/// character positions enough for line tracking. Returns cleaned source
/// and whether every string literal was terminated.
fn clean_source(source: &str) -> (String, bool) {
    let bytes = source.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    let mut valid = true;
    while index < bytes.len() {
        let byte = bytes[index];
        // Comment: skip to end of line (keep the newline).
        if byte == b'#' {
            while index < bytes.len() && bytes[index] != b'\n' {
                out.push(b' ');
                index += 1;
            }
            continue;
        }
        // String literal?
        if byte == b'"' || byte == b'\'' {
            let quote = byte;
            let triple = index + 2 < bytes.len()
                && bytes[index + 1] == quote
                && bytes[index + 2] == quote;
            let start = index;
            index += if triple { 3 } else { 1 };
            let mut terminated = false;
            while index < bytes.len() {
                if bytes[index] == b'\\' {
                    // Escape: skip the next character, keep layout.
                    out.push(b' ');
                    index += 1;
                    if index < bytes.len() {
                        if bytes[index] == b'\n' {
                            out.push(b'\n');
                        } else {
                            out.push(b' ');
                        }
                        index += 1;
                    }
                    continue;
                }
                if triple {
                    if bytes[index] == quote
                        && index + 2 < bytes.len()
                        && bytes[index + 1] == quote
                        && bytes[index + 2] == quote
                    {
                        index += 3;
                        terminated = true;
                        break;
                    }
                    out.push(if bytes[index] == b'\n' { b'\n' } else { b' ' });
                    index += 1;
                } else {
                    if bytes[index] == quote {
                        index += 1;
                        terminated = true;
                        break;
                    }
                    if bytes[index] == b'\n' {
                        // Unterminated single-line string.
                        break;
                    }
                    out.push(b' ');
                    index += 1;
                }
            }
            if !terminated {
                valid = false;
            }
            continue;
        }
        out.push(byte);
        index += 1;
    }
    (String::from_utf8_lossy(&out).to_string(), valid)
}

/// Join physical lines into logical statements (bracket continuation +
/// trailing backslash).
fn logical_statements(cleaned: &str) -> Vec<Cleaned> {
    let mut statements = Vec::new();
    let mut current = String::new();
    let mut start_line = 1usize;
    let mut start_indent = 0usize;
    let mut line = 1usize;
    let mut depth = 0i32;
    let mut pending = false;
    for physical in cleaned.lines() {
        let ends_with_backslash = physical.trim_end().ends_with('\\') && depth == 0;
        let mut open_delta = 0i32;
        for character in physical.chars() {
            match character {
                '(' | '[' | '{' => open_delta += 1,
                ')' | ']' | '}' => open_delta -= 1,
                _ => {}
            }
        }
        if !pending && current.is_empty() {
            start_line = line;
            start_indent = physical.len() - physical.trim_start().len();
        }
        if !current.is_empty() {
            current.push(' ');
        }
        let piece = if ends_with_backslash {
            &physical[..physical.len() - 1]
        } else {
            physical
        };
        current.push_str(piece.trim());
        depth += open_delta;
        pending = ends_with_backslash || depth > 0;
        if !pending {
            if !current.trim().is_empty() {
                statements.push(Cleaned {
                    text: current.trim().to_string(),
                    line: start_line,
                    indent: start_indent,
                });
            }
            current.clear();
        }
        line += 1;
    }
    if !current.trim().is_empty() {
        statements.push(Cleaned {
            text: current.trim().to_string(),
            line: start_line,
            indent: start_indent,
        });
    }
    statements
}

fn is_identifier_start(character: char) -> bool {
    character.is_ascii_alphabetic() || character == '_'
}

fn is_identifier_part(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
}

/// Split a statement into leading keyword and the rest.
fn split_keyword(text: &str) -> Option<(String, &str)> {
    let mut characters = text.char_indices();
    let first = characters.next()?;
    if !is_identifier_start(first.1) {
        return None;
    }
    let mut end = first.0 + first.1.len_utf8();
    for (position, character) in characters {
        if is_identifier_part(character) {
            end = position + character.len_utf8();
        } else {
            break;
        }
    }
    let keyword = &text[..end];
    let rest = text[end..].trim_start();
    if rest.is_empty() {
        None
    } else {
        Some((keyword.to_string(), rest))
    }
}

/// Strip an `as alias` suffix and surrounding whitespace.
fn strip_alias(part: &str) -> String {
    let lower = part.trim();
    if let Some(position) = lower.find(" as ") {
        return lower[..position].trim().to_string();
    }
    lower.to_string()
}

/// Remove matching outer parentheses.
fn strip_parens(text: &str) -> &str {
    let trimmed = text.trim();
    if trimmed.starts_with('(') && trimmed.ends_with(')') {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

/// Scan one Python source file (never executes it).
pub fn scan_source(source: &str) -> ModuleScan {
    let (cleaned, syntax_valid) = clean_source(source);
    let mut scan = ModuleScan {
        syntax_valid,
        ..ModuleScan::default()
    };
    for statement in logical_statements(&cleaned) {
        let text = statement.text.as_str();
        let Some((keyword, rest)) = split_keyword(text) else {
            continue;
        };
        match keyword.as_str() {
            "import" => {
                for part in rest.split(',') {
                    let module = strip_alias(part);
                    if module.is_empty() {
                        continue;
                    }
                    scan.imports.push(ImportRef {
                        kind: "import".to_string(),
                        module: Some(module),
                        names: Vec::new(),
                        level: 0,
                        line: statement.line,
                    });
                }
            }
            "from" => {
                if let Some(import_ref) = parse_from(rest, statement.line) {
                    scan.imports.push(import_ref);
                }
            }
            "def" => {
                if statement.indent == 0 {
                    if let Some(name) = definition_name(rest) {
                        scan.functions.push(name);
                    }
                }
            }
            "class" => {
                if statement.indent == 0 {
                    if let Some(name) = definition_name(rest) {
                        scan.classes.push(name);
                    }
                }
            }
            _ => {}
        }
    }
    scan
}

/// Name defined by `def name(...)` / `class name(...)` heads.
fn definition_name(rest: &str) -> Option<String> {
    let mut name = String::new();
    for character in rest.chars() {
        if name.is_empty() {
            if is_identifier_start(character) {
                name.push(character);
            } else {
                return None;
            }
        } else if is_identifier_part(character) {
            name.push(character);
        } else {
            break;
        }
    }
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

/// Parse the tail of a `from` statement: `<dotted-module> import <names>`.
fn parse_from(rest: &str, line: usize) -> Option<ImportRef> {
    let import_position = rest.find(" import ")?;
    let head = rest[..import_position].trim();
    let tail = rest[import_position + " import ".len()..].trim();
    let tail = strip_parens(tail);

    let mut level = 0usize;
    let mut index = 0usize;
    let head_bytes = head.as_bytes();
    while index < head_bytes.len() && head_bytes[index] == b'.' {
        level += 1;
        index += 1;
    }
    let module_part = head[index..].trim();
    let module = if module_part.is_empty() {
        None
    } else {
        Some(module_part.to_string())
    };

    let mut names = Vec::new();
    for part in tail.split(',') {
        let name = strip_alias(part);
        if name.is_empty() {
            continue;
        }
        names.push(name);
    }
    Some(ImportRef {
        kind: "from".to_string(),
        module,
        names,
        level,
        line,
    })
}

/// Restricted-subset feature scan (conservative: over-reporting is safe
/// because the restricted backend fails closed anyway).
pub fn scan_features(source: &str) -> Vec<FeatureIssue> {
    let (cleaned, _) = clean_source(source);
    let mut issues = Vec::new();
    for statement in logical_statements(&cleaned) {
        let text = statement.text.as_str();
        let keyword = split_keyword(text).map(|(keyword, _)| keyword);
        if let Some(keyword) = keyword {
            if keyword == "async" {
                issues.push(FeatureIssue {
                    line: statement.line,
                    feature: "async".to_string(),
                    message: "async functions are not in the restricted subset".to_string(),
                });
            }
        }
        if text.contains("yield") {
            issues.push(FeatureIssue {
                line: statement.line,
                feature: "generators".to_string(),
                message: "generators are not in the restricted subset".to_string(),
            });
        }
        if text.contains("eval(") || text.contains("exec(") {
            issues.push(FeatureIssue {
                line: statement.line,
                feature: "dynamic-eval".to_string(),
                message: "dynamic evaluation is not in the restricted subset".to_string(),
            });
        }
        if text.contains("__import__(") || text.contains("importlib.") {
            issues.push(FeatureIssue {
                line: statement.line,
                feature: "dynamic-import".to_string(),
                message: "dynamic imports are not in the restricted subset".to_string(),
            });
        }
        if text.contains("metaclass=") {
            issues.push(FeatureIssue {
                line: statement.line,
                feature: "metaclass".to_string(),
                message: "metaclasses are not in the restricted subset".to_string(),
            });
        }
        if text.starts_with('@') {
            issues.push(FeatureIssue {
                line: statement.line,
                feature: "decorator".to_string(),
                message: "custom decorators are not in the restricted subset".to_string(),
            });
        }
        // Multiple inheritance: `class X(A, B):`
        if let Some((keyword, rest)) = split_keyword(text) {
            if keyword == "class" {
                if let Some(colon) = rest.find(':') {
                    let header = &rest[..colon];
                    if header.matches(',').count() >= 1 && header.contains('(') {
                        issues.push(FeatureIssue {
                            line: statement.line,
                            feature: "multiple-inheritance".to_string(),
                            message: "multiple inheritance is not in the restricted subset"
                                .to_string(),
                        });
                    }
                }
            }
        }
    }
    issues
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_plain_imports() {
        let scan = scan_source("import os\nimport a.b as ab, c\n");
        assert_eq!(scan.imports.len(), 3);
        assert_eq!(scan.imports[0].module.as_deref(), Some("os"));
        assert_eq!(scan.imports[1].module.as_deref(), Some("a.b"));
        assert_eq!(scan.imports[2].module.as_deref(), Some("c"));
    }

    #[test]
    fn scans_from_imports_with_levels() {
        let scan = scan_source("from . import sibling\nfrom ..pkg import a as b, c\n");
        assert_eq!(scan.imports.len(), 2);
        assert_eq!(scan.imports[0].level, 1);
        assert_eq!(scan.imports[0].module, None);
        assert_eq!(scan.imports[1].level, 2);
        assert_eq!(scan.imports[1].module.as_deref(), Some("pkg"));
        assert_eq!(scan.imports[1].names, vec!["a", "c"]);
    }

    #[test]
    fn imports_inside_functions_count() {
        let source = "def f():\n    import json\n    from . import helper\n";
        let scan = scan_source(source);
        assert_eq!(scan.imports.len(), 2);
        assert_eq!(scan.imports[0].line, 2);
    }

    #[test]
    fn strings_and_comments_are_ignored() {
        let source = "# import fake\nx = \"import not_real\"\ny = 'from . import x'\nimport real\n";
        let scan = scan_source(source);
        assert_eq!(scan.imports.len(), 1);
        assert_eq!(scan.imports[0].module.as_deref(), Some("real"));
    }

    #[test]
    fn multiline_imports() {
        let source = "from pkg import (\n    a,\n    b,\n)\n";
        let scan = scan_source(source);
        assert_eq!(scan.imports.len(), 1);
        assert_eq!(scan.imports[0].names, vec!["a", "b"]);
    }

    #[test]
    fn top_level_definitions() {
        let source = "import os\n\ndef one():\n    def nested():\n        pass\n\nclass Klass:\n    def method(self):\n        pass\n";
        let scan = scan_source(source);
        assert_eq!(scan.functions, vec!["one"]);
        assert_eq!(scan.classes, vec!["Klass"]);
    }

    #[test]
    fn unterminated_string_detected() {
        let scan = scan_source("x = \"oops\n");
        assert!(!scan.syntax_valid);
        let scan = scan_source("x = \"fine\"\n");
        assert!(scan.syntax_valid);
    }

    #[test]
    fn triple_quoted_strings_span_lines() {
        let source = "text = \"\"\"\nimport not_real\n\"\"\"\nimport real\n";
        let scan = scan_source(source);
        assert_eq!(scan.imports.len(), 1);
        assert_eq!(scan.imports[0].module.as_deref(), Some("real"));
    }

    #[test]
    fn features_detected() {
        let source = "import os\n\n@decorator\ndef f():\n    yield 1\n\nclass A(B, C):\n    pass\n\nasync def g():\n    pass\n\nx = eval(\"1\")\n";
        let issues = scan_features(source);
        let features: Vec<&str> = issues.iter().map(|issue| issue.feature.as_str()).collect();
        assert!(features.contains(&"decorator"));
        assert!(features.contains(&"generators"));
        assert!(features.contains(&"multiple-inheritance"));
        assert!(features.contains(&"async"));
        assert!(features.contains(&"dynamic-eval"));
    }
}
