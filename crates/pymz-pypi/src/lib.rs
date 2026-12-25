//! PyPI ingestion and package conversion (analyze / convert), ported
//! from the Python `convert.py` + `resolver.py` + `classify.py`.
//!
//! Fail-closed rules preserved exactly: `--format mzx` refuses with a
//! written compatibility report; unverifiable wheels are skipped with
//! messages, never silently.

pub mod client;
pub mod marker;
pub mod requirement;
pub mod version;
pub mod wheel;
pub mod zip;

use std::fs;
use std::path::PathBuf;

use pymz_util::json_dumps_sorted;
use pymz_util::Json;
use pymz_util::PymzError;
use pymz_util::Result;
use requirement::canonical_name;
use requirement::parse_requirement;

/// Conversion options (mirrors the Python `ConvertOptions`).
#[derive(Debug, Clone)]
pub struct ConvertOptions {
    pub input: String,
    pub target_name: String,
    pub mode: String,
    pub fmt: String,
    pub pin_version: Option<String>,
    pub out_dir: PathBuf,
    pub output: Option<PathBuf>,
    pub extras: Vec<String>,
    pub vendor_deps: bool,
    pub python_version: String,
    pub compiler: Option<String>,
    pub python_include: Option<PathBuf>,
    pub sysroot: Option<PathBuf>,
    pub cc_flags: String,
}

impl Default for ConvertOptions {
    fn default() -> Self {
        ConvertOptions {
            input: String::new(),
            target_name: "linux-aarch64".to_string(),
            mode: "hybrid".to_string(),
            fmt: "native".to_string(),
            pin_version: None,
            out_dir: PathBuf::from("dist"),
            output: None,
            extras: Vec::new(),
            vendor_deps: false,
            python_version: "3.11".to_string(),
            compiler: None,
            python_include: None,
            sysroot: None,
            cc_flags: "3".to_string(),
        }
    }
}

/// One resolved package in the dependency graph.
#[derive(Debug, Clone)]
pub struct PackageSummary {
    pub name: String,
    pub version: String,
    pub file_kind: String,
    pub requires_python: Option<String>,
    pub required_by: Vec<String>,
    pub native_extension_count: usize,
    pub language: Option<String>,
}

/// Analysis result for `pymz analyze` and convert bookkeeping.
#[derive(Debug, Clone, Default)]
pub struct AnalysisResult {
    pub name: String,
    pub version: Option<String>,
    pub requires_python: Option<String>,
    pub summary: Option<String>,
    pub dependency_count: usize,
    pub native_extension_count: usize,
    pub total_download_bytes: u64,
    pub packages: Vec<PackageSummary>,
    pub problems: Vec<String>,
}

impl AnalysisResult {
    /// `pymz-compatibility/1` report (the fail-closed MZX statement).
    pub fn compatibility_report(&self, target_name: &str, mode: &str) -> Json {
        let packages: Vec<Json> = self
            .packages
            .iter()
            .map(|package| {
                Json::Obj(vec![
                    ("name".to_string(), Json::Str(package.name.clone())),
                    ("version".to_string(), Json::Str(package.version.clone())),
                    ("file_kind".to_string(), Json::Str(package.file_kind.clone())),
                    (
                        "language".to_string(),
                        match &package.language {
                            Some(language) => Json::Str(language.clone()),
                            None => Json::Null,
                        },
                    ),
                    (
                        "native_extensions".to_string(),
                        Json::Int(package.native_extension_count as i64),
                    ),
                    (
                        "required_by".to_string(),
                        Json::Arr(
                            package
                                .required_by
                                .iter()
                                .map(|name| Json::Str(name.clone()))
                                .collect(),
                        ),
                    ),
                ])
            })
            .collect();
        Json::Obj(vec![
            ("schema".to_string(), Json::Str("pymz-compatibility/1".to_string())),
            ("pymz_version".to_string(), Json::Str(pymz_util::VERSION.to_string())),
            ("input".to_string(), Json::Str(String::new())),
            (
                "package".to_string(),
                Json::Obj(vec![
                    ("name".to_string(), Json::Str(self.name.clone())),
                    (
                        "version".to_string(),
                        match &self.version {
                            Some(version) => Json::Str(version.clone()),
                            None => Json::Null,
                        },
                    ),
                    (
                        "python_version_required".to_string(),
                        match &self.requires_python {
                            Some(text) => Json::Str(text.clone()),
                            None => Json::Null,
                        },
                    ),
                ]),
            ),
            (
                "target".to_string(),
                Json::Obj(vec![
                    ("name".to_string(), Json::Str(target_name.to_string())),
                    ("mode".to_string(), Json::Str(mode.to_string())),
                ]),
            ),
            ("dependency_count".to_string(), Json::Int(self.dependency_count as i64)),
            ("packages".to_string(), Json::Arr(packages)),
            ("problems".to_string(), Json::Arr(self.problems.iter().map(|p| Json::Str(p.clone())).collect())),
            ("mzx_status".to_string(), Json::Str("pending".to_string())),
            (
                "mzx_blockers".to_string(),
                Json::Arr(vec![Json::Str(
                    "No CPython-hybrid MZX module backend exists yet (Phase 6): MZX \
                     library modules must export the MZX ABI v1 (mz_module_init / \
                     mz_value_free), which CPython extension wheels do not."
                        .to_string(),
                )]),
            ),
        ])
    }
}

/// Analyze a PyPI input: resolve the dependency graph with target
/// markers, classify every package, and download + inspect wheels to
/// count native extensions (nothing is executed).
pub fn analyze_input(options: &ConvertOptions) -> Result<AnalysisResult> {
    let spec = client::parse_input(&options.input)?;
    let canonical = canonical_name(&spec.project);
    let payload = client::fetch_project(&canonical)?;
    let release = client::select_release(
        &payload,
        spec.pin.as_deref(),
        &options.python_version,
    )?
    .ok_or_else(|| {
        PymzError::new(format!(
            "no release of {canonical} satisfies the constraints for Python {}",
            options.python_version
        ))
    })?;
    let info = payload.get("info").cloned().unwrap_or(Json::Null);
    let mut result = AnalysisResult {
        name: info.str_field("name").to_string(),
        version: Some(release.version.clone()),
        requires_python: match info.get("requires_python") {
            Some(Json::Str(text)) => Some(text.clone()),
            _ => None,
        },
        summary: match info.get("summary") {
            Some(Json::Str(text)) => Some(text.clone()),
            _ => None,
        },
        ..AnalysisResult::default()
    };
    if result.name.is_empty() {
        result.name = canonical.clone();
    }

    // Marker environment for the target.
    let env = marker::target_environment(&options.python_version, &options.target_name);

    // Resolve the dependency graph (BFS, markers evaluated against the
    // target environment; undecidable markers skip the dependency with
    // a recorded problem).
    let mut queue: Vec<(String, Vec<String>)> = vec![(canonical.clone(), Vec::new())];
    let mut seen: Vec<String> = Vec::new();
    let mut summaries: Vec<PackageSummary> = Vec::new();
    let mut problems: Vec<String> = Vec::new();

    while let Some((package_name, required_by)) = queue.pop() {
        if seen.contains(&package_name) {
            continue;
        }
        seen.push(package_name.clone());
        let payload = if package_name == canonical {
            payload.clone()
        } else {
            match client::fetch_project(&package_name) {
                Ok(payload) => payload,
                Err(error) => {
                    problems.push(format!("{package_name}: {}", error.message));
                    continue;
                }
            }
        };
        let release = match client::select_release(&payload, None, &options.python_version) {
            Ok(Some(release)) => release,
            Ok(None) => {
                problems.push(format!(
                    "{package_name}: no compatible release for Python {}",
                    options.python_version
                ));
                continue;
            }
            Err(error) => {
                problems.push(format!("{package_name}: {}", error.message));
                continue;
            }
        };
        let info = payload.get("info").cloned().unwrap_or(Json::Null);
        // Prefer a platform wheel, then a pure wheel, then an sdist.
        let mut kind = String::new();
        let mut chosen: Option<client::ReleaseFile> = None;
        for file in &release.files {
            if file.packagetype != "bdist_wheel" {
                continue;
            }
            if let Some(class) = wheel::classify_wheel(
                &file.filename,
                &options.target_name,
                &options.python_version,
            ) {
                if kind.is_empty() || (kind == "wheel-pure" && class == "wheel-target") {
                    kind = class.to_string();
                    chosen = Some(file.clone());
                }
            }
        }
        if kind.is_empty() {
            for file in &release.files {
                if file.packagetype == "sdist" {
                    kind = "sdist".to_string();
                    chosen = Some(file.clone());
                    break;
                }
            }
        }
        if kind.is_empty() {
            problems.push(format!(
                "{package_name}=={}: no compatible distribution for the target",
                release.version
            ));
            continue;
        }
        let chosen_file = chosen.expect("a file was chosen with the kind");

        // Dependency requirements for the next BFS level.
        let mut requirements: Vec<String> = Vec::new();
        if package_name == canonical {
            if let Some(Json::Arr(items)) = info.get("requires_dist") {
                for item in items {
                    if let Some(text) = item.as_str() {
                        requirements.push(text.to_string());
                    }
                }
            }
        }

        let mut summary = PackageSummary {
            name: info.str_field("name").to_string(),
            version: release.version.clone(),
            file_kind: kind.clone(),
            requires_python: match info.get("requires_python") {
                Some(Json::Str(text)) => Some(text.clone()),
                _ => None,
            },
            required_by,
            native_extension_count: 0,
            language: None,
        };
        if summary.name.is_empty() {
            summary.name = package_name.clone();
        }

        // Inspect the wheel to count native extensions and read METADATA
        // for transitive requirements.
        let mut inspected_requirements: Vec<String> = Vec::new();
        if kind.starts_with("wheel") {
            let cache_dir = std::env::temp_dir().join("pymz-pypi-wheels");
            fs::create_dir_all(&cache_dir)?;
            let destination = cache_dir.join(&chosen_file.filename);
            match client::download_file(&chosen_file, &destination) {
                Ok(path) => match wheel::inspect_wheel(&path) {
                    Ok(inspection) => {
                        summary.native_extension_count = inspection.extension_files.len();
                        summary.language = wheel::generator_language(inspection.generator.as_deref()).map(str::to_string);
                        inspected_requirements = inspection.requires_dist.clone();
                    }
                    Err(error) => problems.push(format!(
                        "{}=={}: wheel inspection failed: {}",
                        summary.name, summary.version, error.message
                    )),
                },
                Err(error) => problems.push(format!(
                    "{}=={}: download failed: {}",
                    summary.name, summary.version, error.message
                )),
            }
        }
        result.total_download_bytes += chosen_file.size;
        result.native_extension_count += summary.native_extension_count;
        summaries.push(summary.clone());

        for text in requirements.iter().chain(inspected_requirements.iter()) {
            let req = match parse_requirement(text) {
                Ok(req) => req,
                Err(error) => {
                    problems.push(format!("{package_name}: unparsable requirement {text:?}: {}", error.message));
                    continue;
                }
            };
            // Marker gate (extras other than the requested ones are skipped).
            if let Some(marker_text) = &req.marker {
                let mut env_with_extra = env.clone();
                if let Some(extra) = req.extras.first() {
                    env_with_extra.insert("extra".to_string(), extra.clone());
                }
                match marker::evaluate_marker(marker_text, &env_with_extra) {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(error) => {
                        problems.push(format!(
                            "{package_name}: undecidable marker {marker_text:?}: {}",
                            error.message
                        ));
                        continue;
                    }
                }
            }
            if !req.extras.is_empty()
                && !options.extras.iter().any(|wanted| req.extras.contains(wanted))
                && package_name == canonical
            {
                continue;
            }
            let dependency = canonical_name(&req.name);
            if !seen.contains(&dependency) {
                let mut parents = vec![summary.name.clone()];
                parents.extend(summary.required_by.iter().cloned());
                queue.push((dependency, parents));
            }
        }
    }

    result.packages = summaries;
    result.dependency_count = result.packages.len().saturating_sub(1);
    result.problems = problems;
    Ok(result)
}

/// Full conversion. Fails closed (`Err`) for MZX output and unsupported
/// modes; hybrid mode stages verified wheels into the output tree and
/// writes `dependencies.json`.
pub fn convert(
    options: &ConvertOptions,
    log: &dyn Fn(&str),
) -> Result<Json> {
    let analysis = analyze_input(options)?;
    let name = analysis.name.clone();

    if options.fmt == "mzx" {
        let report = analysis.compatibility_report(&options.target_name, &options.mode);
        let report_path = options.out_dir.join(format!("{}.compatibility.json", safe_name(&name)));
        fs::create_dir_all(&options.out_dir)?;
        fs::write(
            &report_path,
            format!("{}\n", json_dumps_sorted(&report)),
        )
        .map_err(|error| PymzError::new(format!("cannot write {report_path:?}: {error}")))?;
        return Err(PymzError::new(format!(
            "MZX packaging is pending the native/hybrid MZX module backends (Phase 5/6): \
             the confirmed MZXL container writer and verifier are implemented, but an \
             honest payload for a CPython-dependent package does not exist yet (the wheel \
             binaries export the CPython ABI, not the MZX ABI). A compatibility report \
             was written to {}.",
            report_path.display()
        )));
    }

    match options.mode.as_str() {
        "hybrid" => {
            // Stage the root wheel (and dependencies with --vendor-deps).
            let cache_dir = std::env::temp_dir().join("pymz-pypi-wheels");
            fs::create_dir_all(&cache_dir)?;
            let package_dir = options.out_dir.join(&name);
            let mut vendored: usize = 0;
            for package in &analysis.packages {
                if !options.vendor_deps && package.name != analysis.name {
                    continue;
                }
                if !package.file_kind.starts_with("wheel") {
                    log(&format!(
                        "skip {}: no verified wheel ({})",
                        package.name, package.file_kind
                    ));
                    continue;
                }
                // Re-download (verified) and extract.
                let spec = client::parse_input(&package.name)?;
                let version_pin = format!("=={}", package.version);
                let payload = client::fetch_project(&canonical_name(&package.name))?;
                let release = client::select_release(
                    &payload,
                    spec.pin.as_deref().or(Some(version_pin.as_str())),
                    &options.python_version,
                )?
                .ok_or_else(|| {
                    PymzError::new(format!(
                        "no release for {} during staging",
                        package.name
                    ))
                })?;
                let file = release
                    .files
                    .iter()
                    .find(|file| {
                        wheel::classify_wheel(
                            &file.filename,
                            &options.target_name,
                            &options.python_version,
                        )
                        .map(|class| class == package.file_kind)
                        .unwrap_or(false)
                    })
                    .ok_or_else(|| {
                        PymzError::new(format!(
                            "wheel for {}=={} disappeared",
                            package.name, package.version
                        ))
                    })?;
                let destination = cache_dir.join(&file.filename);
                client::download_file(file, &destination)?;
                let inspection = wheel::inspect_wheel(&destination)?;
                if !inspection.record_verified {
                    log(&format!(
                        "skip {}: wheel integrity unverifiable",
                        package.name
                    ));
                    continue;
                }
                wheel::extract_wheel(&destination, &package_dir)?;
                log(&format!(
                    "vendored {}=={} ({})",
                    package.name, package.version, package.file_kind
                ));
                vendored += 1;
            }
            if vendored == 0 {
                return Err(PymzError::new(
                    "No verified wheels could be staged for the hybrid tree; nothing was \
                     produced."
                        .to_string(),
                ));
            }
            let report = analysis.compatibility_report(&options.target_name, &options.mode);
            let dependencies_path = options.out_dir.join("dependencies.json");
            fs::create_dir_all(&options.out_dir)?;
            fs::write(
                &dependencies_path,
                format!("{}\n", json_dumps_sorted(&report)),
            )
            .map_err(|error| {
                PymzError::new(format!("cannot write {dependencies_path:?}: {error}"))
            })?;
            Ok(Json::Obj(vec![
                ("package".to_string(), Json::Str(name)),
                (
                    "version".to_string(),
                    match analysis.version {
                        Some(version) => Json::Str(version),
                        None => Json::Null,
                    },
                ),
                ("dependency_count".to_string(), Json::Int(analysis.dependency_count as i64)),
                ("mode".to_string(), Json::Str(options.mode.clone())),
                ("target".to_string(), Json::Str(options.target_name.clone())),
                ("output".to_string(), Json::Str(package_dir.display().to_string())),
                (
                    "verification".to_string(),
                    Json::Str("wheel RECORD sha256 + ELF architecture verified".to_string()),
                ),
            ]))
        }
        "native" => Err(PymzError::new(
            "Native source builds for PyPI inputs are pending in the Rust engine (the \
             Python reference implementation builds them via `pymz build` on the staged \
             source); use --mode hybrid for verified wheel staging."
                .to_string(),
        )),
        _ => Err(PymzError::new(
            "Portable MZX output requires the restricted-subset compiler (pending): only \
             Python packages inside the documented subset could be packaged runtime-free, \
             and none have been compiled yet."
                .to_string(),
        )),
    }
}

fn safe_name(name: &str) -> String {
    name.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '-'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use version::parse_version;

    #[test]
    fn compatibility_report_shape() {
        let analysis = AnalysisResult {
            name: "demo".to_string(),
            version: Some("1.0".to_string()),
            ..AnalysisResult::default()
        };
        let report = analysis.compatibility_report("linux-aarch64", "hybrid");
        assert_eq!(report.str_field("schema"), "pymz-compatibility/1");
        assert_eq!(report.str_field("mzx_status"), "pending");
        assert!(!report.get("mzx_blockers").and_then(Json::as_arr).unwrap().is_empty());
    }

    #[test]
    fn version_roundtrip() {
        assert!(parse_version("1.2.3").is_some());
        assert!(parse_version("nonsense").is_none());
    }
}
