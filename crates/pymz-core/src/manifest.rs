//! Deterministic build manifests (`pymz-build-manifest/1`).
//!
//! The serialized form is byte-compatible with the Python
//! implementation (`json.dumps(..., indent=2, sort_keys=True)` plus a
//! trailing newline); the differential tests compare bytes directly.

use std::fs;
use std::path::Path;
use std::path::PathBuf;

use pymz_util::json_dumps_sorted;
use pymz_util::json_parse;
use pymz_util::sha256_file;
use pymz_util::Json;
use pymz_util::PymzError;
use pymz_util::Result;

pub const MANIFEST_SCHEMA: &str = "pymz-build-manifest/1";
pub const MANIFEST_FILENAME: &str = "manifest.json";

/// Module entry as recorded in the manifest.
#[derive(Debug, Clone)]
pub struct ModuleEntry {
    pub module: String,
    pub source: String,
    pub source_sha256: String,
    pub artifact: String,
    pub artifact_sha256: String,
    pub imports: Vec<String>,
    pub external: Vec<(String, String)>,
    pub is_package: bool,
    pub cached: bool,
}

/// Compiler/toolchain metadata recorded in the manifest.
#[derive(Debug, Clone, Default)]
pub struct CompilerMeta {
    pub command: String,
    pub python_include: String,
    pub python_abi: String,
    pub toolchain: String,
    pub linker: String,
    pub cython: String,
    pub compiler_id: String,
    pub jobs: usize,
}

/// Assemble the manifest JSON value with deterministic ordering.
#[allow(clippy::too_many_arguments)]
pub fn build_manifest(
    package_name: &str,
    pymz_version: &str,
    mode: &str,
    target_name: &str,
    target_triple: &str,
    optimization: &str,
    modules: &[ModuleEntry],
    dependencies: &[(String, Vec<String>)],
    external: &[(String, String)],
    data_files: &[(String, String)],
    cycles: &[Vec<String>],
    compiler: &CompilerMeta,
) -> Json {
    let mut module_values: Vec<Json> = modules
        .iter()
        .map(|entry| {
            Json::Obj(vec![
                ("module".to_string(), Json::Str(entry.module.clone())),
                ("source".to_string(), Json::Str(entry.source.clone())),
                ("source_sha256".to_string(), Json::Str(entry.source_sha256.clone())),
                ("artifact".to_string(), Json::Str(entry.artifact.clone())),
                ("artifact_sha256".to_string(), Json::Str(entry.artifact_sha256.clone())),
                (
                    "imports".to_string(),
                    Json::Arr(entry.imports.iter().map(|name| Json::Str(name.clone())).collect()),
                ),
                (
                    "external".to_string(),
                    Json::Obj(
                        entry
                            .external
                            .iter()
                            .map(|(name, scope)| (name.clone(), Json::Str(scope.clone())))
                            .collect(),
                    ),
                ),
                ("is_package".to_string(), Json::Bool(entry.is_package)),
                ("cached".to_string(), Json::Bool(entry.cached)),
            ])
        })
        .collect();
    module_values.sort_by(|a, b| {
        let key = |value: &Json| value.str_field("module");
        key(a).cmp(&key(b))
    });

    let dependencies_value = Json::Obj(
        dependencies
            .iter()
            .map(|(name, deps)| {
                (
                    name.clone(),
                    Json::Arr(deps.iter().map(|dep| Json::Str(dep.clone())).collect()),
                )
            })
            .collect(),
    );

    let external_value = Json::Obj(
        external
            .iter()
            .map(|(name, scope)| (name.clone(), Json::Str(scope.clone())))
            .collect(),
    );

    let mut data_values: Vec<Json> = data_files
        .iter()
        .map(|(path, digest)| {
            Json::Obj(vec![
                ("path".to_string(), Json::Str(path.clone())),
                ("sha256".to_string(), Json::Str(digest.clone())),
            ])
        })
        .collect();
    data_values.sort_by(|a, b| a.str_field("path").cmp(&b.str_field("path")));

    let cycles_value = Json::Arr(
        cycles
            .iter()
            .map(|cycle| Json::Arr(cycle.iter().map(|name| Json::Str(name.clone())).collect()))
            .collect(),
    );

    Json::Obj(vec![
        ("schema".to_string(), Json::Str(MANIFEST_SCHEMA.to_string())),
        ("pymz_version".to_string(), Json::Str(pymz_version.to_string())),
        (
            "package".to_string(),
            Json::Obj(vec![
                ("name".to_string(), Json::Str(package_name.to_string())),
                ("module_count".to_string(), Json::Int(modules.len() as i64)),
                ("data_file_count".to_string(), Json::Int(data_files.len() as i64)),
            ]),
        ),
        ("mode".to_string(), Json::Str(mode.to_string())),
        (
            "target".to_string(),
            Json::Obj(vec![
                ("name".to_string(), Json::Str(target_name.to_string())),
                ("triple".to_string(), Json::Str(target_triple.to_string())),
            ]),
        ),
        ("optimization".to_string(), Json::Str(optimization.to_string())),
        (
            "compiler".to_string(),
            Json::Obj(vec![
                ("command".to_string(), Json::Str(compiler.command.clone())),
                ("python_include".to_string(), Json::Str(compiler.python_include.clone())),
                ("python_abi".to_string(), Json::Str(compiler.python_abi.clone())),
                ("toolchain".to_string(), Json::Str(compiler.toolchain.clone())),
                ("linker".to_string(), Json::Str(compiler.linker.clone())),
                ("cython".to_string(), Json::Str(compiler.cython.clone())),
                ("compiler_id".to_string(), Json::Str(compiler.compiler_id.clone())),
                ("jobs".to_string(), Json::Int(compiler.jobs as i64)),
            ]),
        ),
        ("modules".to_string(), Json::Arr(module_values)),
        ("dependencies".to_string(), dependencies_value),
        ("external".to_string(), external_value),
        ("data_files".to_string(), Json::Arr(data_values)),
        ("cycles".to_string(), cycles_value),
    ])
}

/// Write the manifest with the exact Python serialization (sorted keys,
/// 2-space indent, trailing newline).
pub fn write_manifest(manifest: &Json, path: &Path) -> Result<PathBuf> {
    let text = format!("{}\n", json_dumps_sorted(manifest));
    pymz_util::atomic_write(path, text.as_bytes())?;
    Ok(path.to_path_buf())
}

/// Read and structurally validate a manifest.
pub fn read_manifest(path: &Path) -> Result<Json> {
    let text = fs::read_to_string(path)
        .map_err(|error| PymzError::new(format!("Cannot read manifest {}: {error}", path.display())))?;
    let data = json_parse(&text)
        .map_err(|error| PymzError::new(format!("Cannot read manifest {}: {error}", path.display())))?;
    if data.str_field("schema") != MANIFEST_SCHEMA {
        return Err(PymzError::new(format!(
            "{}: not a Pymz build manifest (expected schema {MANIFEST_SCHEMA})", path.display()
        )));
    }
    for key in ["package", "mode", "target", "modules", "dependencies", "data_files"] {
        if data.get(key).is_none() {
            return Err(PymzError::new(format!(
                "{}: manifest is missing required key {key:?}", path.display()
            )));
        }
    }
    Ok(data)
}

/// Locate manifest.json for a build output directory or file path.
pub fn find_manifest(path: &Path) -> Result<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if path.is_file() {
        candidates.push(path.to_path_buf());
        candidates.push(path.with_file_name(MANIFEST_FILENAME));
    } else if path.is_dir() {
        candidates.push(path.join(MANIFEST_FILENAME));
        candidates.push(path.join("dist").join(MANIFEST_FILENAME));
    }
    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }
    Err(PymzError::new(format!(
        "No {MANIFEST_FILENAME} found for {} (expected a Pymz build output directory)",
        path.display()
    )))
}

/// Re-verify every recorded checksum (artifacts + data files).
pub fn verify_manifest(manifest_path: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    let manifest = match read_manifest(manifest_path) {
        Ok(data) => data,
        Err(error) => return vec![error.message],
    };
    let base = manifest_path.parent().unwrap_or_else(|| Path::new("."));
    if let Some(Json::Arr(modules)) = manifest.get("modules") {
        for entry in modules {
            let artifact_rel = entry.str_field("artifact");
            let recorded = entry.str_field("artifact_sha256");
            let artifact = base.join(&artifact_rel);
            match sha256_file(&artifact) {
                Ok(actual) => {
                    if actual != recorded {
                        errors.push(format!(
                            "{artifact_rel}: sha256 mismatch (manifest {recorded}, file {actual})"
                        ));
                    }
                }
                Err(error) => errors.push(format!("{artifact_rel}: {}", error.message)),
            }
        }
    }
    if let Some(Json::Arr(data_files)) = manifest.get("data_files") {
        for entry in data_files {
            let rel = entry.str_field("path");
            let recorded = entry.str_field("sha256");
            let file = base.join(&rel);
            match sha256_file(&file) {
                Ok(actual) => {
                    if actual != recorded {
                        errors.push(format!("{rel}: sha256 mismatch (manifest {recorded}, file {actual})"));
                    }
                }
                Err(error) => errors.push(format!("{rel}: {}", error.message)),
            }
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_serialization_matches_python_bytes() {
        // Reference generated with the Python implementation:
        // json.dumps(manifest, indent=2, sort_keys=True) + "\n"
        let manifest = Json::Obj(vec![
            ("schema".to_string(), Json::Str(MANIFEST_SCHEMA.to_string())),
            (
                "package".to_string(),
                Json::Obj(vec![
                    ("name".to_string(), Json::Str("demo".to_string())),
                    ("module_count".to_string(), Json::Int(1)),
                    ("data_file_count".to_string(), Json::Int(0)),
                ]),
            ),
            ("mode".to_string(), Json::Str("native".to_string())),
            ("cycles".to_string(), Json::Arr(vec![])),
        ]);
        assert_eq!(
            format!("{}\n", json_dumps_sorted(&manifest)),
            "{\n  \"cycles\": [],\n  \"mode\": \"native\",\n  \"package\": {\n    \"data_file_count\": 0,\n    \"module_count\": 1,\n    \"name\": \"demo\"\n  },\n  \"schema\": \"pymz-build-manifest/1\"\n}\n"
        );
    }

    #[test]
    fn manifest_write_read_verify() {
        let root = std::env::temp_dir().join("pymz-core-manifest");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("demo")).unwrap();
        let artifact = root.join("demo").join("m.so");
        fs::write(&artifact, b"payload").unwrap();
        let entry = ModuleEntry {
            module: "demo.m".to_string(),
            source: "demo/m.py".to_string(),
            source_sha256: sha256_file(Path::new("Cargo.toml")).unwrap_or_default(),
            artifact: "demo/m.so".to_string(),
            artifact_sha256: pymz_util::sha256_hex(b"payload"),
            imports: vec![],
            external: vec![],
            is_package: false,
            cached: false,
        };
        let manifest = build_manifest(
            "demo",
            "0.2.0",
            "native",
            "linux-aarch64",
            "aarch64-linux-gnu",
            "2",
            &[entry],
            &[("demo.m".to_string(), vec![])],
            &[],
            &[],
            &[],
            &CompilerMeta::default(),
        );
        let path = write_manifest(&manifest, &root.join(MANIFEST_FILENAME)).unwrap();
        let read_back = read_manifest(&path).unwrap();
        assert_eq!(read_back.str_field("mode"), "native");
        assert!(verify_manifest(&path).is_empty());
        // Tamper.
        fs::write(&artifact, b"tampered").unwrap();
        assert!(!verify_manifest(&path).is_empty());
        let _ = fs::remove_dir_all(&root);
    }
}
