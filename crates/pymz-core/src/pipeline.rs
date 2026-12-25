//! The six-stage build pipeline (analysis → resolution → codegen →
//! compile → package → verify), with parallel execution and the
//! content-addressed cache, ported from the Python `builder.py`.

use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::time::Instant;

use pymz_backend::compile_shared;
use pymz_backend::cythonize_module;
use pymz_cache::artifact_cache_key;
use pymz_cache::BuildCache;
use pymz_cache::CacheKeyInputs;
use pymz_config::resolve_jobs;
use pymz_linker::deployment_relpath;
use pymz_linker::get_target;
use pymz_linker::host_matches;
use pymz_mzx::elf_check_file;
use pymz_parser::discover;
use pymz_parser::resolve_package_imports;
use pymz_parser::Package;
use pymz_scheduler::build_graph;
use pymz_scheduler::run_parallel;
use pymz_toolchain::probe_toolchain;
use pymz_util::sha256_file;
use pymz_util::PymzError;
use pymz_util::Result;

use crate::manifest::build_manifest;
use crate::manifest::verify_manifest;
use crate::manifest::write_manifest;
use crate::manifest::CompilerMeta;
use crate::manifest::MANIFEST_FILENAME;
use crate::manifest::ModuleEntry;

/// Build options (mirrors the Python `BuildOptions` defaults).
#[derive(Debug, Clone)]
pub struct BuildOptions {
    pub source: PathBuf,
    pub target_name: String,
    pub mode: String,
    pub fmt: String,
    pub optimization: String,
    pub out_dir: PathBuf,
    pub work_dir: PathBuf,
    pub compiler: Option<String>,
    pub target_triple: Option<String>,
    pub sysroot: Option<PathBuf>,
    pub python_include: Option<PathBuf>,
    pub jobs: String,
    pub use_cache: bool,
    pub debug_info: bool,
}

impl Default for BuildOptions {
    fn default() -> Self {
        BuildOptions {
            source: PathBuf::from("."),
            target_name: "linux-aarch64".to_string(),
            mode: "native".to_string(),
            fmt: "native".to_string(),
            optimization: "3".to_string(),
            out_dir: PathBuf::from("dist"),
            work_dir: PathBuf::from("build"),
            compiler: None,
            target_triple: None,
            sysroot: None,
            python_include: None,
            jobs: "auto".to_string(),
            use_cache: true,
            debug_info: false,
        }
    }
}

/// Per-stage wall-clock timings (seconds).
#[derive(Debug, Clone, Default)]
pub struct BuildTimings {
    pub analyze: f64,
    pub resolve: f64,
    pub generate: f64,
    pub compile: f64,
    pub package: f64,
    pub verify: f64,
    pub total: f64,
}

/// Build result summary.
#[derive(Debug, Clone)]
pub struct BuildResult {
    pub out_dir: PathBuf,
    pub package_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub module_count: usize,
    pub data_file_count: usize,
    pub cycles: Vec<Vec<String>>,
    pub timings: BuildTimings,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub jobs: usize,
}

/// Progress/log callbacks (None prints nothing — used by benchmarks).
pub type ProgressFn<'a> = &'a dyn Fn(usize, usize, &str);
pub type LogFn<'a> = &'a dyn Fn(&str);

struct Printer<'a> {
    stage_count: usize,
    progress: Option<ProgressFn<'a>>,
    log: Option<LogFn<'a>>,
}

impl<'a> Printer<'a> {
    fn new(progress: Option<ProgressFn<'a>>, log: Option<LogFn<'a>>) -> Self {
        Printer {
            stage_count: 0,
            progress,
            log,
        }
    }

    fn stage(&mut self, label: &str) {
        self.stage_count += 1;
        if let Some(progress) = self.progress {
            progress(self.stage_count, 6, label);
        }
    }

    fn log(&self, message: &str) {
        if let Some(log) = self.log {
            log(message);
        }
    }
}

const MODES: &[&str] = &["native", "embedded", "restricted"];
const FORMATS: &[&str] = &["native", "mzx"];
const OPT_LEVELS: &[&str] = &["0", "1", "2", "3", "s"];

struct ModuleTask {
    module: String,
    relpath: String,
    source: PathBuf,
    generated: PathBuf,
    artifact: PathBuf,
    is_package: bool,
    source_sha256: String,
    imports: Vec<String>,
    external: Vec<(String, String)>,
    cache_key: String,
    cached_path: Option<PathBuf>,
}

fn validate_options(options: &BuildOptions) -> Result<()> {
    if !MODES.contains(&options.mode.as_str()) {
        return Err(PymzError::new(format!(
            "Unknown mode {:?} (choose from {}).",
            options.mode,
            MODES.join(", ")
        )));
    }
    if !FORMATS.contains(&options.fmt.as_str()) {
        return Err(PymzError::new(format!(
            "Unknown format {:?} (choose from {}).",
            options.fmt,
            FORMATS.join(", ")
        )));
    }
    if !OPT_LEVELS.contains(&options.optimization.as_str()) {
        return Err(PymzError::new(
            "Optimization level must be one of 0, 1, 2, 3, s.".to_string(),
        ));
    }
    if options.fmt == "mzx" {
        return Err(PymzError::new(
            "MZX packaging is pending Mozhi integration (Phase 5). The MZXL container \
             and module ABI specification is confirmed and documented in \
             docs/MZX_SPEC.md; until the packager is implemented, use --format native."
                .to_string(),
        ));
    }
    if options.mode == "embedded" {
        return Err(PymzError::new(
            "Embedded CPython runtime bundling is not implemented yet; use --mode \
             native (CPython extension) for now."
                .to_string(),
        ));
    }
    Ok(())
}

fn check_layout(source: &Path, dirs: &[&Path]) -> Result<()> {
    let root = source
        .canonicalize()
        .unwrap_or_else(|_| source.to_path_buf());
    for directory in dirs {
        let resolved = directory
            .canonicalize()
            .unwrap_or_else(|_| directory.to_path_buf());
        if resolved == root || resolved.starts_with(&root) {
            return Err(PymzError::new(format!(
                "Build directory {} must not be inside the source package {}.",
                directory.display(),
                source.display()
            )));
        }
    }
    Ok(())
}

/// Run the full staged build; errors fail closed.
pub fn build_package(
    options: &BuildOptions,
    progress: Option<ProgressFn<'_>>,
    log: Option<LogFn<'_>>,
) -> Result<BuildResult> {
    let total_start = Instant::now();
    let mut timings = BuildTimings::default();
    let mut out = Printer::new(progress, log);

    validate_options(options)?;
    let target = get_target(&options.target_name).map_err(PymzError::new)?;
    check_layout(&options.source, &[&options.out_dir, &options.work_dir])?;
    let jobs = resolve_jobs(&options.jobs).map_err(PymzError::new)?;
    let mut cache = BuildCache::new(options.use_cache);

    // Stage 1: analyze
    let started = Instant::now();
    out.stage("Analyzing package");
    let package = analyze_package(options, &mut out)?;
    timings.analyze = started.elapsed().as_secs_f64();

    // Stage 2: resolve
    let started = Instant::now();
    out.stage("Resolving dependencies");
    let resolved = resolve_package_imports(&package);
    let mut failures: Vec<(String, Vec<String>)> = resolved
        .iter()
        .filter(|(_, result)| !result.errors.is_empty())
        .map(|(name, result)| (name.clone(), result.errors.clone()))
        .collect();
    failures.sort();
    if !failures.is_empty() {
        let detail = failures
            .iter()
            .map(|(name, errors)| format!("{name}: {}", errors.join("; ")))
            .collect::<Vec<String>>()
            .join("; ");
        return Err(PymzError::new(format!("Unresolvable imports: {detail}")));
    }
    let graph = {
        let mut edges: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        for (name, result) in &resolved {
            edges.insert(name.clone(), result.internal.clone());
        }
        build_graph(&edges)
    };
    for cycle in &graph.cycles {
        out.log(&format!("warning: circular dependency: {}", cycle.join(" -> ")));
    }
    let mut external: Vec<(String, String)> = Vec::new();
    for result in resolved.values() {
        for (name, scope) in &result.external {
            if !external.iter().any(|(existing, _)| existing == name) {
                external.push((name.clone(), scope.clone()));
            }
        }
    }
    external.sort();
    if !external.is_empty() {
        let listing = external
            .iter()
            .map(|(name, scope)| format!("{name} ({scope})"))
            .collect::<Vec<String>>()
            .join(", ");
        out.log(&format!("External dependencies: {listing}"));
    }
    timings.resolve = started.elapsed().as_secs_f64();

    // Restricted mode: fail closed with the feature report.
    if options.mode == "restricted" {
        restricted_gate(&package)?;
    }

    // Plan tasks (cache lookup happens exactly once per module).
    let toolchain = probe_toolchain(options.compiler.as_deref());
    let triple = options
        .target_triple
        .clone()
        .unwrap_or_else(|| target.triple.to_string());
    let extra_flags = std::env::var("MZPY_CXXFLAGS").unwrap_or_default();
    let mut linker_flags: Vec<String> = Vec::new();
    if toolchain.linker == "lld" {
        linker_flags.push("-fuse-ld=lld".to_string());
    }

    let single_file = package.is_single_file();
    let mut tasks: Vec<ModuleTask> = Vec::new();
    for module in &graph.order {
        let info = package
            .modules
            .iter()
            .find(|info| &info.module == module)
            .expect("graph node has a module");
        let generated = options
            .work_dir
            .join(Path::new(&info.relpath).with_extension("cpp"));
        let rel_artifact = deployment_relpath(&info.relpath, single_file);
        let artifact = if single_file {
            options.out_dir.join(rel_artifact)
        } else {
            options.out_dir.join(&package.name).join(rel_artifact)
        };
        let source_bytes = fs::read(&info.path).map_err(|error| {
            PymzError::new(format!("cannot read {}: {error}", info.path.display()))
        })?;
        let key = artifact_cache_key(&CacheKeyInputs {
            module,
            source_bytes: &source_bytes,
            target_triple: &triple,
            optimization: &options.optimization,
            extra_flags: &extra_flags,
            linker: &toolchain.linker,
            pymz_version: pymz_util::VERSION,
            cython_id: &toolchain.cython_id,
            compiler_id: &toolchain.compiler_id,
        });
        let cached_path = cache.get(&key);
        let result = resolved.get(module).cloned().unwrap_or_default();
        tasks.push(ModuleTask {
            module: module.clone(),
            relpath: info.relpath.clone(),
            source: info.path.clone(),
            generated,
            artifact,
            is_package: info.is_package,
            source_sha256: sha256_file(&info.path)?,
            imports: result.internal,
            external: result.external,
            cache_key: key,
            cached_path,
        });
    }

    // Stage 3: generate (Cython), parallel, cached.
    let started = Instant::now();
    out.stage("Generating native code");
    let cython = toolchain
        .cython
        .clone()
        .ok_or_else(|| PymzError::new("Cython missing. Install with: python -m pip install Cython".to_string()))?;
    let task_refs: Vec<&ModuleTask> = tasks.iter().collect();
    let generate_results = run_parallel(tasks.len(), jobs, |index| -> std::result::Result<PathBuf, String> {
        let task: &ModuleTask = task_refs[index];
        if task.cached_path.is_some() {
            return Ok(PathBuf::new());
        }
        cythonize_module(&task.source, &task.generated, &task.module, &cython)
            .map(|_| task.generated.clone())
            .map_err(|error| error.message)
    })
    .map_err(PymzError::new)?;
    let _ = &generate_results;
    for task in &tasks {
        if task.cached_path.is_some() {
            out.log(&format!("cache hit {} (codegen skipped)", task.module));
        } else {
            out.log(&format!("cython {} -> {}", task.relpath, task.module));
        }
    }
    timings.generate = started.elapsed().as_secs_f64();

    // Stage 4: compile, parallel, cached.
    let started = Instant::now();
    out.stage("Compiling target binary");
    let native = host_matches(&target);
    let compiler_for_build: Option<String> = match &options.compiler {
        Some(explicit) => Some(explicit.clone()),
        None => {
            if native {
                Some("c++".to_string())
            } else {
                None
            }
        }
    };
    let include_dir: Option<PathBuf> = options.python_include.clone();
    let compile_results = run_parallel(tasks.len(), jobs, |index| -> std::result::Result<PathBuf, String> {
        let task: &ModuleTask = task_refs[index];
        if let Some(cached) = &task.cached_path {
            if let Some(parent) = task.artifact.parent() {
                fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            fs::copy(cached, &task.artifact).map_err(|error| {
                format!(
                    "cannot copy cache artifact {} -> {}: {error}",
                    cached.display(),
                    task.artifact.display()
                )
            })?;
            return Ok(task.artifact.clone());
        }
        compile_shared(
            &task.generated,
            &task.artifact,
            &options.target_name,
            &options.optimization,
            compiler_for_build.as_deref(),
            options.target_triple.as_deref(),
            options.sysroot.as_deref(),
            include_dir.as_deref(),
            &linker_flags,
            options.debug_info,
        )
        .map_err(|error| error.message)?;
        Ok(task.artifact.clone())
    })
    .map_err(PymzError::new)?;
    // Cache writes are serialized after compilation (atomic writes).
    for (task, artifact) in tasks.iter().zip(compile_results.iter()) {
        if task.cached_path.is_none() {
            cache.put(&task.cache_key, task.artifact.as_path())?;
        }
        if task.cached_path.is_some() {
            out.log(&format!("cache hit {} -> {}", task.module, artifact.display()));
        } else {
            out.log(&format!("compile {} -> {}", task.module, artifact.display()));
        }
    }
    timings.compile = started.elapsed().as_secs_f64();

    // Stage 5: package deployment tree + manifest.
    let started = Instant::now();
    out.stage("Packaging deployment tree");
    let package_dir = if single_file {
        options.out_dir.clone()
    } else {
        options.out_dir.join(&package.name)
    };
    for data_file in &package.data_files {
        let destination = package_dir.join(&data_file.relpath);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&data_file.path, &destination).map_err(|error| {
            PymzError::new(format!(
                "cannot copy data {}: {error}",
                data_file.path.display()
            ))
        })?;
        out.log(&format!("data {}", data_file.relpath));
    }
    let data_entries: Vec<(String, String)> = package
        .data_files
        .iter()
        .map(|file| {
            (
                if single_file {
                    file.relpath.clone()
                } else {
                    format!("{}/{}", package.name, file.relpath)
                },
                sha256_file(&file.path).unwrap_or_default(),
            )
        })
        .collect();

    let module_entries: Vec<ModuleEntry> = tasks
        .iter()
        .map(|task| -> Result<ModuleEntry> {
            Ok(ModuleEntry {
                module: task.module.clone(),
                source: task.relpath.clone(),
                source_sha256: task.source_sha256.clone(),
                artifact: task
                    .artifact
                    .strip_prefix(&options.out_dir)
                    .map(|path| path.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| task.artifact.display().to_string()),
                artifact_sha256: sha256_file(&task.artifact)?,
                imports: task.imports.clone(),
                external: task.external.clone(),
                is_package: task.is_package,
                cached: task.cached_path.is_some(),
            })
        })
        .collect::<Result<Vec<_>>>()?;

    let dependencies: Vec<(String, Vec<String>)> = {
        let mut list: Vec<(String, Vec<String>)> = resolved
            .iter()
            .map(|(name, result)| (name.clone(), result.internal.clone()))
            .collect();
        list.sort();
        list
    };

    let compiler_meta = CompilerMeta {
        command: compiler_for_build.clone().unwrap_or_default(),
        python_include: include_dir
            .as_ref()
            .and_then(|path| path.file_name().map(|name| name.to_string_lossy().to_string()))
            .unwrap_or_default(),
        python_abi: python_abi_tag(include_dir.as_deref()),
        toolchain: if native { "native" } else { "cross" }.to_string(),
        linker: toolchain.linker.clone(),
        cython: toolchain.cython_id.clone(),
        compiler_id: toolchain.compiler_id.clone(),
        jobs,
    };

    let manifest = build_manifest(
        &package.name,
        pymz_util::VERSION,
        &options.mode,
        target.name,
        target.triple,
        &options.optimization,
        &module_entries,
        &dependencies,
        &external,
        &data_entries,
        &graph.cycles,
        &compiler_meta,
    );
    let manifest_path = write_manifest(&manifest, &options.out_dir.join(MANIFEST_FILENAME))?;
    timings.package = started.elapsed().as_secs_f64();

    // Stage 6: verify (checksums + ELF machine), fail closed.
    let started = Instant::now();
    out.stage("Verifying output");
    let errors = verify_manifest(&manifest_path);
    if !errors.is_empty() {
        return Err(PymzError::new(format!(
            "Output verification failed: {}",
            errors.join("; ")
        )));
    }
    let arch = machine_name_for(target.name);
    for entry in &module_entries {
        let artifact = options.out_dir.join(&entry.artifact);
        let info = elf_check_file(&artifact, arch).map_err(|error| {
            PymzError::new(format!("{}: {}", entry.artifact, error.message))
        })?;
        let label = elf_machine_label(info.machine);
        out.log(&format!("ELF {}: {}, shared object", entry.artifact, label));
    }
    out.log("SHA-256 checksums and ELF architecture verified");
    timings.verify = started.elapsed().as_secs_f64();

    timings.total = total_start.elapsed().as_secs_f64();
    let cache_hits = cache.hits();
    let cache_misses = cache.misses();

    Ok(BuildResult {
        out_dir: options.out_dir.clone(),
        package_dir,
        manifest_path,
        module_count: package.modules.len(),
        data_file_count: package.data_files.len(),
        cycles: graph.cycles,
        timings,
        cache_hits,
        cache_misses,
        jobs,
    })
}

fn analyze_package(options: &BuildOptions, out: &mut Printer<'_>) -> Result<Package> {
    let package = discover(&options.source)?;
    let broken: Vec<&pymz_parser::ModuleInfo> = package
        .modules
        .iter()
        .filter(|info| !info.scan.syntax_valid)
        .collect();
    if !broken.is_empty() {
        let details = broken
            .iter()
            .map(|info| format!("{}: unterminated string literal", info.relpath))
            .collect::<Vec<String>>()
            .join("; ");
        return Err(PymzError::new(format!(
            "Source contains syntax errors: {details}"
        )));
    }
    let invalid: Vec<String> = package
        .modules
        .iter()
        .filter(|info| !info.name_valid)
        .map(|info| info.module.clone())
        .collect();
    if package.name.is_empty() || !invalid.is_empty() {
        let mut names = invalid;
        names.sort();
        names.dedup();
        if package.name.is_empty() {
            names.insert(0, options.source.display().to_string());
        }
        return Err(PymzError::new(format!(
            "Package and module names must be importable Python identifiers: {}",
            names.join(", ")
        )));
    }
    out.log(&format!(
        "Package {}: {} module(s), {} data file(s)",
        package.name,
        package.modules.len(),
        package.data_files.len()
    ));
    Ok(package)
}

fn restricted_gate(package: &Package) -> Result<()> {
    let mut issues: Vec<String> = Vec::new();
    for info in &package.modules {
        let source = fs::read_to_string(&info.path).unwrap_or_default();
        for issue in pymz_parser::scan::scan_features(&source) {
            issues.push(format!("{}:{} {}", info.module, issue.line, issue.message));
        }
    }
    if !issues.is_empty() {
        let sample = issues.iter().take(10).cloned().collect::<Vec<String>>().join("; ");
        let more = if issues.len() > 10 {
            format!(" (and {} more)", issues.len() - 10)
        } else {
            String::new()
        };
        return Err(PymzError::new(format!(
            "Restricted native mode does not support these features: {sample}{more}"
        )));
    }
    Err(PymzError::new(
        "The package fits the planned restricted subset, but the restricted native code \
         generator is not implemented yet; use --mode native for a CPython extension build."
            .to_string(),
    ))
}

fn machine_name_for(target_name: &str) -> &'static str {
    match target_name {
        "android-arm64" | "linux-aarch64" => "aarch64",
        _ => "x86-64",
    }
}

fn elf_machine_label(machine: u16) -> &'static str {
    match machine {
        183 => "AArch64",
        62 => "Advanced Micro Devices X86-64",
        _ => "unknown",
    }
}

fn python_abi_tag(include_dir: Option<&Path>) -> String {
    // Determine the ABI tag from the Python headers directory, e.g.
    // Python 3.11 -> "cp311".
    let directory = match include_dir {
        Some(path) => path,
        None => return "unknown".to_string(),
    };
    let header = directory.join("Python.h");
    let content = match fs::read_to_string(&header) {
        Ok(text) => text,
        Err(_) => return "unknown".to_string(),
    };
    let mut major: Option<String> = None;
    let mut minor: Option<String> = None;
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("#define PY_MAJOR_VERSION ") {
            major = Some(rest.trim().to_string());
        }
        if let Some(rest) = trimmed.strip_prefix("#define PY_MINOR_VERSION ") {
            minor = Some(rest.trim().to_string());
        }
    }
    match (major, minor) {
        (Some(major), Some(minor)) => format!("cp{major}{minor}"),
        _ => "unknown".to_string(),
    }
}
