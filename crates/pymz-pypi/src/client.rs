//! PyPI access: input spec parsing, JSON metadata via a controlled
//! `curl` subprocess (Rust std has no TLS; curl is an external tool
//! dependency like the C++ compiler), release selection, downloads.

use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use crate::version::parse_version;
use crate::version::satisfies;
use crate::version::Version;
use pymz_util::json_parse_bytes;
use pymz_util::sha256_hex;
use pymz_util::Json;
use pymz_util::PymzError;
use pymz_util::Result;

const PYPI_JSON_URL: &str = "https://pypi.org/pypi";
const REQUEST_TIMEOUT: &str = "60";

/// A parsed input: project name plus optional pinned version.
#[derive(Debug, Clone)]
pub struct InputSpec {
    pub project: String,
    pub pin: Option<String>,
    pub url: Option<String>,
}

/// Parse "name", "name==1.2", "name>=1", or a PyPI project URL.
pub fn parse_input(text: &str) -> Result<InputSpec> {
    let text = text.trim();
    if text.is_empty() {
        return Err(PymzError::new("empty input".to_string()));
    }
    if text.starts_with("https://") || text.starts_with("http://") {
        // https://pypi.org/project/<name>[/]
        let path = text
            .trim_start_matches("https://")
            .trim_start_matches("http://");
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        if parts.len() >= 2 && (parts[0] == "pypi.org" || parts[0] == "pypi.net") && parts[1] == "project" {
            let name = parts.get(2).copied().unwrap_or_default();
            let pin = parts.get(3).map(|value| value.to_string());
            if name.is_empty() {
                return Err(PymzError::new(format!("cannot parse project URL: {text}")));
            }
            return Ok(InputSpec {
                project: name.to_string(),
                pin,
                url: Some(text.to_string()),
            });
        }
        return Err(PymzError::new(format!(
            "only pypi.org project URLs are supported: {text}"
        )));
    }
    // name[operator version]
    let operators = ["==", ">=", "<=", "~=", ">", "<", "!="];
    for operator in operators {
        if let Some(position) = text.find(operator) {
            let name = text[..position].trim();
            let pin = text[position + operator.len()..].trim();
            if name.is_empty() || pin.is_empty() {
                return Err(PymzError::new(format!("cannot parse input: {text}")));
            }
            return Ok(InputSpec {
                project: name.to_string(),
                pin: Some(format!("{operator}{pin}")),
                url: None,
            });
        }
    }
    Ok(InputSpec {
        project: text.to_string(),
        pin: None,
        url: None,
    })
}

fn curl_bytes(url: &str) -> Result<Vec<u8>> {
    let output = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            REQUEST_TIMEOUT,
            "--retry",
            "2",
            url,
        ])
        .output()
        .map_err(|error| PymzError::new(format!("curl is required for PyPI access: {error}")))?;
    if !output.status.success() {
        return Err(PymzError::new(format!(
            "request failed ({}): {}",
            output.status.code().unwrap_or(-1),
            url
        )));
    }
    Ok(output.stdout)
}

/// Fetch the full project payload from the PyPI JSON API.
pub fn fetch_project(name: &str) -> Result<Json> {
    let canonical = crate::requirement::canonical_name(name);
    let url = format!("{PYPI_JSON_URL}/{canonical}/json");
    let bytes = curl_bytes(&url)?;
    json_parse_bytes(&bytes)
        .map_err(|error| PymzError::new(format!("pypi.org response for {canonical}: {}", error.message)))
}

/// One file of a release.
#[derive(Debug, Clone)]
pub struct ReleaseFile {
    pub filename: String,
    pub url: String,
    pub sha256: Option<String>,
    pub size: u64,
    pub packagetype: String,
    pub yanked: bool,
    pub requires_python: Option<String>,
}

/// One release version with its files.
#[derive(Debug, Clone)]
pub struct Release {
    pub version: String,
    pub parsed: Option<Version>,
    pub files: Vec<ReleaseFile>,
}

/// Release selection: highest version that satisfies the pin and
/// `requires_python`, preferring non-prereleases (matching the Python
/// implementation's selection order).
pub fn select_release(
    payload: &Json,
    pin: Option<&str>,
    python_version: &str,
) -> Result<Option<Release>> {
    payload
        .get("info")
        .ok_or_else(|| PymzError::new("pypi.org response is missing info".to_string()))?;

    let mut releases: Vec<(String, Vec<ReleaseFile>)> = Vec::new();
    if let Some(Json::Obj(entries)) = payload.get("releases") {
        for (version, files) in entries {
            let mut release_files = Vec::new();
            if let Some(Json::Arr(items)) = files {
                for item in items {
                    let has_sha256 = item
                        .get("digests")
                        .and_then(|digests| digests.get("sha256"))
                        .and_then(Json::as_str)
                        .map(str::to_string);
                    release_files.push(ReleaseFile {
                        filename: item.str_field("filename"),
                        url: item.str_field("url"),
                        sha256: has_sha256,
                        size: item.get("size").and_then(Json::as_i64).unwrap_or(0) as u64,
                        packagetype: item.str_field("packagetype"),
                        yanked: matches!(item.get("yanked"), Some(Json::Bool(true))),
                        requires_python: match item.get("requires_python") {
                            Some(Json::Str(text)) => Some(text.clone()),
                            _ => None,
                        },
                    });
                }
            }
            releases.push((version.clone(), release_files));
        }
    }
    if releases.is_empty() {
        return Ok(None);
    }

    let interpreter = parse_version(python_version);
    let pin_specs = match pin {
        None => Vec::new(),
        Some(text) => crate::version::parse_specifier_set(Some(text)).ok_or_else(|| {
            PymzError::new(format!("cannot parse version constraint: {text}"))
        })?,
    };

    let mut candidates: Vec<Release> = Vec::new();
    for (version, files) in releases {
        let parsed = parse_version(&version);
        let Some(parsed) = parsed else {
            continue;
        };
        if satisfies(&parsed, Some(&pin_specs)) != Some(true) {
            continue;
        }
        // Keep only files whose requires_python admits the interpreter;
        // undecidable constraints exclude the file (fail closed).
        let files: Vec<ReleaseFile> = files
            .into_iter()
            .filter(|file| match &file.requires_python {
                None => true,
                Some(requires) => {
                    match (crate::version::parse_specifier_set(Some(requires)), &interpreter) {
                        (Some(specs), Some(interpreter)) => {
                            satisfies(interpreter, Some(&specs)) == Some(true)
                        }
                        _ => false,
                    }
                }
            })
            .collect();
        if files.is_empty() {
            continue;
        }
        candidates.push(Release {
            version: version.clone(),
            parsed: Some(parsed),
            files,
        });
    }

    // Prefer non-prereleases; pick the highest version in that pool.
    let stable: Vec<&Release> = candidates
        .iter()
        .filter(|release| !release.parsed.as_ref().map(|v| v.is_prerelease()).unwrap_or(false))
        .collect();
    let pool: Vec<&Release> = if stable.is_empty() {
        candidates.iter().collect()
    } else {
        stable
    };
    let best = pool
        .into_iter()
        .max_by(|a, b| a.parsed.cmp(&b.parsed))
        .cloned();
    Ok(best)
}

/// Download a file, verifying its SHA-256 (mandatory; missing digests
/// are rejected — integrity verification never degrades).
pub fn download_file(file: &ReleaseFile, destination: &Path) -> Result<PathBuf> {
    let digest = file
        .sha256
        .clone()
        .ok_or_else(|| PymzError::new(format!(
            "no sha256 digest published for {}; refusing to install unverified files",
            file.filename
        )))?;
    let output = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "300",
            "--retry",
            "2",
            "-o",
        ])
        .arg(destination)
        .arg(&file.url)
        .output()
        .map_err(|error| PymzError::new(format!("curl download failed: {error}")))?;
    if !output.status.success() {
        return Err(PymzError::new(format!(
            "download failed ({}): {}",
            output.status.code().unwrap_or(-1),
            file.url
        )));
    }
    let bytes = std::fs::read(destination)?;
    let actual = sha256_hex(&bytes);
    if actual != digest {
        return Err(PymzError::new(format!(
            "sha256 mismatch for {}: expected {digest}, got {actual}",
            file.filename
        )));
    }
    Ok(destination.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_forms() {
        let spec = parse_input("six").unwrap();
        assert_eq!(spec.project, "six");
        assert!(spec.pin.is_none());
        let spec = parse_input("manim==0.18.0").unwrap();
        assert_eq!(spec.project, "manim");
        assert_eq!(spec.pin.unwrap(), "==0.18.0");
        let spec = parse_input("https://pypi.org/project/six/").unwrap();
        assert_eq!(spec.project, "six");
        assert!(parse_input("https://example.com/x").is_err());
    }
}
