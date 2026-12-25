//! Requirement parsing (PEP 508 subset): `name[extras]specifier;marker`.

use crate::version::parse_specifier_set;
use crate::version::Specifier;
use pymz_util::PymzError;
use pymz_util::Result;

#[derive(Debug, Clone, Default)]
pub struct Requirement {
    pub name: String,
    pub extras: Vec<String>,
    pub specifiers: Vec<Specifier>,
    /// Raw specifier text (None when unparsable).
    pub specifier_text: Option<String>,
    pub marker: Option<String>,
}

/// Canonicalize a project name per PEP 503.
pub fn canonical_name(name: &str) -> String {
    name.trim()
        .to_ascii_lowercase()
        .split(['-', '_', '.'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<&str>>()
        .join("-")
}

/// Parse one requirement line.
pub fn parse_requirement(text: &str) -> Result<Requirement> {
    let mut requirement = Requirement::default();
    let (head, marker) = match text.split_once(';') {
        Some((head, marker)) => (head.trim(), Some(marker.trim().to_string())),
        None => (text.trim(), None),
    };
    if head.is_empty() {
        return Err(PymzError::new(format!("empty requirement: {text:?}")));
    }
    let (name_part, spec_part) = match head.find(|c: char| c == '<' || c == '>' || c == '=' || c == '!' || c == '~') {
        Some(position) => (head[..position].trim(), Some(head[position..].trim())),
        None => (head.trim(), None),
    };
    // Strip extras: name[extra1,extra2]
    let (name, extras) = match name_part.find('[') {
        Some(open) => {
            let close = name_part
                .rfind(']')
                .ok_or_else(|| PymzError::new(format!("unclosed extras in {text:?}")))?;
            let name = name_part[..open].trim();
            let extras = name_part[open + 1..close]
                .split(',')
                .map(|extra| extra.trim().to_string())
                .filter(|extra| !extra.is_empty())
                .collect();
            (name, extras)
        }
        None => (name_part, Vec::new()),
    };
    if name.is_empty() {
        return Err(PymzError::new(format!("missing name in {text:?}")));
    }
    let specifier_text = spec_part.map(str::to_string);
    let specifiers = parse_specifier_set(specifier_text.as_deref())
        .ok_or_else(|| PymzError::new(format!("unparsable specifier {spec_part:?}")))?;
    requirement.name = name.to_string();
    requirement.extras = extras;
    requirement.specifiers = specifiers;
    requirement.specifier_text = specifier_text;
    requirement.marker = marker;
    Ok(requirement)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalization() {
        assert_eq!(canonical_name("Zope.Interface"), "zope-interface");
        assert_eq!(canonical_name("python_dateutil"), "python-dateutil");
    }

    #[test]
    fn requirement_forms() {
        let req = parse_requirement("six>=1.9 ; python_version != '3.0.*'").unwrap();
        assert_eq!(req.name, "six");
        assert_eq!(req.specifiers.len(), 1);
        assert_eq!(req.marker.unwrap(), "python_version != '3.0.*'");
        let req = parse_requirement("manim[render]").unwrap();
        assert_eq!(req.name, "manim");
        assert_eq!(req.extras, vec!["render"]);
        let req = parse_requirement("numpy").unwrap();
        assert_eq!(req.name, "numpy");
        assert!(req.specifiers.is_empty());
    }

    #[test]
    fn unparsable_specifiers_error() {
        // Like the Python reference, junk version text still parses into
        // a specifier (it simply never matches); malformed syntax (an
        // operator inside the version, missing name) is what errors.
        assert!(parse_requirement("x == nonsense?").is_ok());
        assert!(parse_requirement("x == >= 2").is_err());
        assert!(parse_requirement("").is_err());
    }
}
