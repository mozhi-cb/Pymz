//! PEP 440 version parsing and specifier matching, ported from the
//! Python `markers.py` (simple release forms, prefix/wildcard matching,
//! compatible-release `~=`).

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Version {
    pub release: Vec<u64>,
    /// ("a"|"b"|"rc", n)
    pub pre: Option<(String, u64)>,
    pub post: Option<u64>,
    pub dev: Option<u64>,
}

impl Version {
    pub fn is_prerelease(&self) -> bool {
        self.pre.is_some() || self.dev.is_some()
    }

    pub fn public(&self) -> String {
        let mut text = self
            .release
            .iter()
            .map(|part| part.to_string())
            .collect::<Vec<String>>()
            .join(".");
        if let Some((label, number)) = &self.pre {
            text.push_str(&format!("{label}{number}"));
        }
        if let Some(post) = self.post {
            text.push_str(&format!(".post{post}"));
        }
        text
    }

    /// Total order matching the PEP 440 sort key semantics:
    /// `<dev-only> < <pre-release> < <final>`, and `.postN` above the
    /// plain release.
    fn sort_key(&self) -> (Vec<u64>, (u8, u64), u8, u64, u8, u64) {
        let pre = match &self.pre {
            Some((label, number)) => {
                let rank = match label.as_str() {
                    "a" => 1u8,
                    "b" => 2u8,
                    _ => 3u8, // "rc"
                };
                (rank, *number)
            }
            None => {
                if self.post.is_none() && self.dev.is_some() {
                    // A bare `.devN` version sorts before pre-releases.
                    (0u8, 0u64)
                } else {
                    // A final release sorts above any pre-release.
                    (4u8, 0u64)
                }
            }
        };
        let post = match self.post {
            Some(value) => (1u8, value),
            None => (0u8, 0u64),
        };
        let dev = match self.dev {
            Some(value) => (0u8, value),
            None => (1u8, 0u64),
        };
        (self.release.clone(), pre, post.0, post.1, dev.0, dev.1)
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.sort_key().cmp(&other.sort_key())
    }
}

/// Parse a version string; None when it is not a simple PEP 440 form
/// (epochs, `.*` suffixes, and unparsable parts are rejected honestly).
pub fn parse_version(text: &str) -> Option<Version> {
    if text.is_empty() {
        return None;
    }
    let mut raw = text.trim().to_ascii_lowercase();
    if raw.starts_with('v') {
        raw.remove(0);
    }
    if raw.ends_with(".*") {
        return None;
    }
    if raw.contains('!') {
        return None;
    }
    if let Some(position) = raw.find('+') {
        raw.truncate(position);
    }
    let mut dev: Option<u64> = None;
    let mut post: Option<u64> = None;
    let mut pre: Option<(String, u64)> = None;

    if let Some(position) = raw.rfind(".dev") {
        if raw[position + 4..].chars().all(|c| c.is_ascii_digit()) && raw.len() > position + 4 {
            dev = raw[position + 4..].parse().ok();
            raw.truncate(position);
        }
    }
    if let Some(position) = raw.rfind(".post") {
        if raw[position + 5..].chars().all(|c| c.is_ascii_digit()) && raw.len() > position + 5 {
            post = raw[position + 5..].parse().ok();
            raw.truncate(position);
        }
    }
    for (label, prefix) in [("rc", "rc"), ("b", "b"), ("a", "a")] {
        if let Some(position) = raw.rfind(prefix) {
            let tail = &raw[position + prefix.len()..];
            if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(number) = tail.parse::<u64>() {
                    pre = Some((label.to_string(), number));
                    raw.truncate(position);
                    break;
                }
            }
        }
    }
    if raw.is_empty() {
        return None;
    }
    let parts: Vec<&str> = raw.split('.').collect();
    if parts.iter().any(|part| part.is_empty() || !part.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let release: Option<Vec<u64>> = parts
        .iter()
        .map(|part| part.parse::<u64>())
        .collect::<Result<Vec<u64>, _>>()
        .ok();
    Some(Version {
        release: release?,
        pre,
        post,
        dev,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Specifier {
    pub op: String,
    pub version: String,
}

impl Specifier {
    /// True/False when decidable; None when the comparison is unsupported.
    pub fn matches(&self, candidate: &Version) -> Option<bool> {
        if self.version.ends_with(".*") {
            if self.op != "==" && self.op != "!=" {
                return None;
            }
            let prefix = parse_version(&self.version[..self.version.len() - 2])?;
            let matches_prefix = candidate.release.len() >= prefix.release.len()
                && candidate.release[..prefix.release.len()] == prefix.release[..];
            return if self.op == "==" { Some(matches_prefix) } else { Some(!matches_prefix) };
        }
        let target = parse_version(&self.version)?;
        match self.op.as_str() {
            "~=" => {
                if target.release.len() < 2 {
                    return None;
                }
                let floor = target.release.clone();
                let mut ceiling = floor[..floor.len() - 2].to_vec();
                ceiling.push(floor[floor.len() - 2] + 1);
                let ge_floor = candidate.release >= floor || candidate >= &target;
                let below_ceiling = candidate.release < ceiling;
                Some(ge_floor && below_ceiling)
            }
            "===" => Some(candidate.public() == self.version),
            "==" => Some(candidate == &target),
            "!=" => Some(candidate != &target),
            ">=" => Some(candidate >= &target),
            "<=" => Some(candidate <= &target),
            ">" => Some(candidate > &target),
            "<" => Some(candidate < &target),
            _ => None,
        }
    }
}

/// Parse a comma-separated specifier set; None means unparseable.
pub fn parse_specifier_set(text: Option<&str>) -> Option<Vec<Specifier>> {
    let text = match text {
        None => return Some(Vec::new()),
        Some(text) => text.trim(),
    };
    if text.is_empty() {
        return Some(Vec::new());
    }
    let mut specs = Vec::new();
    for chunk in text.split(',') {
        let chunk = chunk.trim();
        if chunk.is_empty() {
            continue;
        }
        let spec = parse_one_specifier(chunk)?;
        specs.push(spec);
    }
    Some(specs)
}

fn parse_one_specifier(chunk: &str) -> Option<Specifier> {
    let operators = ["===", "==", "!=", "~=", ">=", "<=", ">", "<"];
    for operator in operators {
        if let Some(position) = chunk.find(operator) {
            // The operator must be at the start (after whitespace).
            let head = chunk[..position].trim();
            if !head.is_empty() {
                return None;
            }
            let version = chunk[position + operator.len()..].trim();
            if version.is_empty() || version.contains(char::is_whitespace) {
                return None;
            }
            return Some(Specifier {
                op: operator.to_string(),
                version: version.to_string(),
            });
        }
    }
    None
}

/// True when the candidate satisfies every specifier; None when any
/// comparison is undecidable.
pub fn satisfies(candidate: &Version, specs: Option<&[Specifier]>) -> Option<bool> {
    let specs = specs?;
    let mut results: Vec<bool> = Vec::with_capacity(specs.len());
    for spec in specs {
        match spec.matches(candidate) {
            Some(value) => results.push(value),
            None => return None,
        }
    }
    Some(results.into_iter().all(|value| value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_order() {
        let one = parse_version("1.2.3").unwrap();
        let two = parse_version("1.10.0").unwrap();
        assert!(one < two);
        let rc = parse_version("2.0.0rc1").unwrap();
        let final_version = parse_version("2.0.0").unwrap();
        assert!(rc < final_version);
        let dev = parse_version("2.0.0.dev3").unwrap();
        assert!(dev < rc);
        assert!(parse_version("1!2.0").is_none());
        assert!(parse_version("1.0.*").is_none());
        assert!(parse_version("junk").is_none());
    }

    #[test]
    fn specifiers() {
        let candidate = parse_version("3.11.0").unwrap();
        assert!(parse_one_specifier(">=3.6").unwrap().matches(&candidate) == Some(true));
        assert!(parse_one_specifier("<3").unwrap().matches(&candidate) == Some(false));
        // PEP 440 prefix matching
        let wild = parse_one_specifier("==3.11.*").unwrap();
        assert!(wild.matches(&candidate) == Some(true));
        let wild = parse_one_specifier("!=3.0.*").unwrap();
        assert!(wild.matches(&candidate) == Some(true));
        let zero = parse_version("3.0.1").unwrap();
        assert!(parse_one_specifier("!=3.0.*").unwrap().matches(&zero) == Some(false));
        // Compatible release
        let compat = parse_one_specifier("~=3.10").unwrap();
        let v = parse_version("3.11.5").unwrap();
        assert!(compat.matches(&v) == Some(true));
        let v = parse_version("3.9.0").unwrap();
        assert!(compat.matches(&v) == Some(false));
    }

    #[test]
    fn satisfies_sets() {
        let specs = parse_specifier_set(Some("!=3.0.*,!=3.1.*,>=2.7")).unwrap();
        // 1.17.0 is below >=2.7 (tuple ordering, matching the reference).
        let old = parse_version("1.17.0").unwrap();
        assert!(satisfies(&old, Some(&specs)) == Some(false));
        let candidate = parse_version("3.11.0").unwrap();
        assert!(satisfies(&candidate, Some(&specs)) == Some(true));
        let bad = parse_version("3.0.4").unwrap();
        assert!(satisfies(&bad, Some(&specs)) == Some(false));
        // Unparseable chunks make the whole set unparseable.
        assert!(parse_specifier_set(Some("junk spec")).is_none());
    }
}
