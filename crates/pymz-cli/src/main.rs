//! `pymz` — the native Pymz CLI (Rust engine + C++20 backend).
//!
//! Command surface mirrors the Python implementation; see
//! docs/RUST_CPP_MIGRATION_AUDIT.md for the compatibility contract.

use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use pymz_config::resolve_profile;
use pymz_core::build_package;
use pymz_core::BuildOptions;
use pymz_linker::default_host_target;
use pymz_linker::get_target;
use pymz_mzx::verify_file as mzx_verify_file;
use pymz_util::json_dumps_sorted;
use pymz_util::json_parse;
use pymz_util::PymzError;
use pymz_util::Result;

const TARGET_CHOICES: &[&str] = &["linux-aarch64", "android-arm64", "linux-arm64", "aarch64-linux", "android-aarch64"];
const BUILD_MODES: &[&str] = &[
    "native", "embedded", "restricted", "fast", "release", "debug", "portable",
];
const CONVERT_MODES: &[&str] = &["native", "hybrid", "portable"];
const USAGE: &str = "\
usage: pymz <command> [options]
commands:
  inspect     Analyze a Python package, module, or MZX container.
  build       Build a Python package or module as native extensions.
  convert     Convert a PyPI project, name, or local artifact.
  analyze     Analyze a PyPI input: versions, wheels, dependency graph.
  verify      Verify a build output or MZX container.
  info        Show build or package information.
  test        Compatibility test: verify an MZX container or import a build.
  dependencies Show the dependency graph of an input or build.
  cache       Inspect or clear the Pymz build cache.
  benchmark   Measure build performance on synthetic packages.
  clean       Remove build/ and dist/ artifacts.
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = run(args);
    std::process::exit(code);
}

fn error(message: &str) {
    eprintln!("pymz: error: {message}");
}

fn run(args: Vec<String>) -> i32 {
    if args.is_empty() {
        eprint!("{USAGE}");
        return 2;
    }
    if args[0] == "--help" || args[0] == "-h" {
        print!("{USAGE}");
        return 0;
    }
    if args[0] == "--version" || args[0] == "version" {
        println!("pymz {} (native engine, {})", pymz_util::VERSION, pymz_mzx::native_version());
        return 0;
    }
    let command = args[0].as_str();
    let rest = &args[1..];
    let result: Result<i32> = match command {
        "build" => command_build(rest),
        "inspect" => command_inspect(rest),
        "verify" => command_verify(rest),
        "info" => command_info(rest),
        "test" => command_test(rest),
        "dependencies" => command_dependencies(rest),
        "clean" => Ok(command_clean()),
        "cache" => command_cache(rest),
        "benchmark" => command_benchmark(rest),
        "analyze" => command_analyze(rest),
        "convert" => command_convert(rest),
        other => {
            eprint!("{USAGE}");
            error(&format!("unknown command {other:?}"));
            return 2;
        }
    };
    match result {
        Ok(code) => code,
        Err(err) => {
            error(&err.message);
            2
        }
    }
}

// ------------------------------------------------------------ arg parsing

struct Flags {
    positional: Vec<String>,
    values: std::collections::HashMap<String, String>,
    switches: std::collections::HashSet<String>,
}

impl Flags {
    fn parse(args: &[String], value_flags: &[&str]) -> Result<Flags> {
        let mut flags = Flags {
            positional: Vec::new(),
            values: Default::default(),
            switches: Default::default(),
        };
        let mut index = 0;
        while index < args.len() {
            let arg = args[index].as_str();
            if let Some(name) = arg.strip_prefix("--") {
                let (key, inline) = match name.split_once('=') {
                    Some((key, value)) => (key.to_string(), Some(value.to_string())),
                    None => (name.to_string(), None),
                };
                if value_flags.contains(&key.as_str()) {
                    let value = match inline {
                        Some(value) => value,
                        None => {
                            index += 1;
                            args.get(index)
                                .cloned()
                                .ok_or_else(|| PymzError::new(format!("missing value for --{key}")))?
                        }
                    };
                    flags.values.insert(key, value);
                } else {
                    match inline {
                        Some(value) => flags.values.insert(key, value),
                        None => {
                            flags.switches.insert(key);
                            None
                        }
                    };
                }
            } else if let Some(name) = arg.strip_prefix('-')
                && arg.len() > 1
                && !arg.starts_with("--")
            {
                let short = short_to_long(name);
                match short {
                    Some((key, expects_value)) if value_flags.contains(&key) => {
                        if expects_value {
                            index += 1;
                            let value = args.get(index).cloned().ok_or_else(|| {
                                PymzError::new(format!("missing value for -{name}"))
                            })?;
                            flags.values.insert(key, value);
                        }
                    }
                    Some((key, _)) => {
                        flags.switches.insert(key);
                    }
                    None => {
                        flags.positional.push(arg.to_string());
                    }
                }
            } else {
                flags.positional.push(arg.to_string());
            }
            index += 1;
        }
        Ok(flags)
    }

    fn value(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    fn path(&self, key: &str) -> Option<PathBuf> {
        self.value(key).map(PathBuf::from)
    }

    fn on(&self, key: &str) -> bool {
        self.switches.contains(key)
    }

    fn first_positional(&self, what: &str) -> Result<String> {
        self.positional
            .first()
            .cloned()
            .ok_or_else(|| PymzError::new(format!("missing {what}")))
    }
}

fn short_to_long(name: &str) -> Option<(&'static str, bool)> {
    match name {
        "j" => Some(("jobs", true)),
        "O" => Some(("optimize", true)),
        "o" => Some(("output", true)),
        _ => None,
    }
}

// ----------------------------------------------------------------- build

fn command_build(args: &[String]) -> Result<i32> {
    let flags = Flags::parse(
        args,
        &[
            "target", "mode", "format", "out-dir", "cc", "target-triple", "sysroot",
            "python-include", "optimize", "jobs",
        ],
    )?;
    let source = PathBuf::from(flags.first_positional("source path")?);
    let mut target_name = flags.value("target").map(str::to_string);
    if target_name.is_none() {
        let host = default_host_target();
        if let Some(host) = host {
            target_name = Some(host.name.to_string());
        }
    }
    let target_name = match target_name {
        Some(name) => {
            if !TARGET_CHOICES.contains(&name.as_str()) {
                return Err(PymzError::new(format!(
                    "argument --target: invalid choice: {name:?}"
                )));
            }
            name
        }
        None => {
            return Err(PymzError::new(
                "the build host is not a supported target; pass --target explicitly \
                 (supported: android-arm64, linux-aarch64)."
                    .to_string(),
            ));
        }
    };
    let mode_input = flags.value("mode").unwrap_or("native").to_string();
    if !BUILD_MODES.contains(&mode_input.as_str()) {
        return Err(PymzError::new(format!(
            "argument --mode: invalid choice: {mode_input:?}"
        )));
    }
    let format = flags.value("format").unwrap_or("native").to_string();
    if format == "bin" {
        return Err(PymzError::new(
            "--format bin (standalone native executable) requires an embedded CPython \
             runtime bundle or the restricted-subset compiler; neither is implemented yet. \
             Use --format native (CPython extension tree) or --format mzx (MZX container, \
             pending the native module backend)."
                .to_string(),
        ));
    }
    let (mode, optimization, debug_info) =
        resolve_profile(&mode_input, flags.value("optimize"));
    let target = get_target(&target_name).map_err(PymzError::new)?;

    let use_cache = if flags.on("no-cache") { false } else { true };

    println!("Pymz Compiler");
    println!("-------------");
    println!("Source: {}", source.display());
    println!("Target: {} ({})", target.label, target.name);
    let profile_note = if BUILD_MODES.contains(&mode_input.as_str()) && mode_input != mode {
        format!(" (profile {mode_input})")
    } else {
        String::new()
    };
    let backend = match mode.as_str() {
        "native" => "Native (Cython C++ -> shared library)",
        "embedded" => "Embedded CPython runtime",
        _ => "Restricted native (no CPython runtime)",
    };
    println!("Backend: {backend}{profile_note}");
    println!(
        "Optimization: O{optimization}{}",
        if debug_info { " + debug info" } else { "" }
    );
    println!("Jobs: {}", flags.value("jobs").unwrap_or("auto"));
    println!("Cache: {}", if use_cache { "enabled" } else { "disabled" });
    println!();

    let options = BuildOptions {
        source: source.clone(),
        target_name: target.name.to_string(),
        mode,
        fmt: format,
        optimization,
        out_dir: flags.path("out-dir").unwrap_or_else(|| PathBuf::from("dist")),
        work_dir: PathBuf::from("build"),
        compiler: flags.value("cc").map(str::to_string),
        target_triple: flags.value("target-triple").map(str::to_string),
        sysroot: flags.path("sysroot"),
        python_include: flags.path("python-include"),
        jobs: flags.value("jobs").unwrap_or("auto").to_string(),
        use_cache,
        debug_info,
    };

    let progress = |stage: usize, total: usize, label: &str| {
        println!("[{stage}/{total}] {label}");
    };
    let log = |message: &str| println!("{message}");
    let result = build_package(&options, Some(&progress), Some(&log))?;

    println!();
    println!("Build completed.");
    println!(
        "Output: {} ({} module(s), {} data file(s))",
        result.package_dir.display(),
        result.module_count,
        result.data_file_count
    );
    println!("Manifest: {}", result.manifest_path.display());
    if !result.cycles.is_empty() {
        println!(
            "warning: {} circular import(s) recorded in the manifest",
            result.cycles.len()
        );
    }
    let timings = &result.timings;
    println!(
        "Elapsed: {:.2} s (analyze {:.2}, resolve {:.2}, codegen {:.2}, compile {:.2}, \
         package {:.2}, verify {:.2}; jobs {})",
        timings.total,
        timings.analyze,
        timings.resolve,
        timings.generate,
        timings.compile,
        timings.package,
        timings.verify,
        result.jobs
    );
    if result.cache_hits > 0 || result.cache_misses > 0 {
        println!(
            "Cache: {} hit(s), {} miss(es)",
            result.cache_hits, result.cache_misses
        );
    }
    println!("Native extension modules require a compatible CPython runtime at load time.");
    Ok(0)
}

// ---------------------------------------------------------------- inspect

fn command_inspect(args: &[String]) -> Result<i32> {
    let flags = Flags::parse(args, &["target"])?;
    let path = PathBuf::from(flags.first_positional("path")?);
    if path.extension().map(|ext| ext == "mzx").unwrap_or(false) {
        return inspect_mzx(&path, flags.on("json"));
    }
    let package = pymz_parser::discover(&path)?;
    let resolved = pymz_parser::resolve_package_imports(&package);
    let mut edges: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for (name, result) in &resolved {
        edges.insert(name.clone(), result.internal.clone());
    }
    let graph = pymz_scheduler::build_graph(&edges);

    if flags.on("json") {
        let modules: Vec<pymz_util::Json> = package
            .modules
            .iter()
            .map(|info| {
                let result = resolved.get(&info.module);
                pymz_util::Json::Obj(vec![
                    ("module".to_string(), pymz_util::Json::Str(info.module.clone())),
                    ("relpath".to_string(), pymz_util::Json::Str(info.relpath.clone())),
                    ("is_package".to_string(), pymz_util::Json::Bool(info.is_package)),
                    (
                        "functions".to_string(),
                        pymz_util::Json::Arr(
                            info.scan
                                .functions
                                .iter()
                                .map(|name| pymz_util::Json::Str(name.clone()))
                                .collect(),
                        ),
                    ),
                    (
                        "classes".to_string(),
                        pymz_util::Json::Arr(
                            info.scan
                                .classes
                                .iter()
                                .map(|name| pymz_util::Json::Str(name.clone()))
                                .collect(),
                        ),
                    ),
                    (
                        "internal_imports".to_string(),
                        pymz_util::Json::Arr(
                            result
                                .map(|value| value.internal.clone())
                                .unwrap_or_default()
                                .iter()
                                .map(|name| pymz_util::Json::Str(name.clone()))
                                .collect(),
                        ),
                    ),
                    (
                        "external_imports".to_string(),
                        pymz_util::Json::Arr(
                            result
                                .map(|value| value.external.clone())
                                .unwrap_or_default()
                                .into_iter()
                                .map(|(name, scope)| {
                                    pymz_util::Json::Obj(vec![
                                        ("name".to_string(), pymz_util::Json::Str(name)),
                                        ("scope".to_string(), pymz_util::Json::Str(scope)),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                    (
                        "import_errors".to_string(),
                        pymz_util::Json::Arr(
                            result
                                .map(|value| value.errors.clone())
                                .unwrap_or_default()
                                .iter()
                                .map(|message| pymz_util::Json::Str(message.clone()))
                                .collect(),
                        ),
                    ),
                    ("syntax_valid".to_string(), pymz_util::Json::Bool(info.scan.syntax_valid)),
                ])
            })
            .collect();
        let value = pymz_util::Json::Obj(vec![
            ("package".to_string(), pymz_util::Json::Str(package.name.clone())),
            ("modules".to_string(), pymz_util::Json::Arr(modules)),
            (
                "data_files".to_string(),
                pymz_util::Json::Arr(
                    package
                        .data_files
                        .iter()
                        .map(|file| pymz_util::Json::Str(file.relpath.clone()))
                        .collect(),
                ),
            ),
            ("has_root_init".to_string(), pymz_util::Json::Bool(package.has_root_init)),
            (
                "cycles".to_string(),
                pymz_util::Json::Arr(
                    graph
                        .cycles
                        .iter()
                        .map(|cycle| {
                            pymz_util::Json::Arr(
                                cycle.iter().map(|name| pymz_util::Json::Str(name.clone())).collect(),
                            )
                        })
                        .collect(),
                ),
            ),
        ]);
        println!("{}", json_dumps_sorted(&value));
        return Ok(0);
    }

    println!("Package: {}", package.name);
    println!("Modules ({}):", package.modules.len());
    for info in &package.modules {
        println!("  {}", info.module);
        if let Some(result) = resolved.get(&info.module) {
            for target in &result.internal {
                println!("    -> {target}");
            }
            for (name, scope) in &result.external {
                println!("    ?? {name} ({scope})");
            }
            for message in &result.errors {
                println!("    !! {message}");
            }
        }
    }
    println!("Data files ({}):", package.data_files.len());
    for file in &package.data_files {
        println!("  {}", file.relpath);
    }
    if graph.cycles.is_empty() {
        println!("Import cycles: none");
    } else {
        println!("Import cycles ({}):", graph.cycles.len());
        for cycle in &graph.cycles {
            println!("  {}", cycle.join(" -> "));
        }
    }
    Ok(0)
}

fn inspect_mzx(path: &Path, json_output: bool) -> Result<i32> {
    let info = mzx_verify_file(path)?;
    if json_output {
        let value = pymz_util::Json::Obj(vec![
            ("name".to_string(), pymz_util::Json::Str(info.name.clone())),
            ("version".to_string(), pymz_util::Json::Str(info.version.clone())),
            ("module".to_string(), pymz_util::Json::Str(info.module.clone())),
            ("platform".to_string(), pymz_util::Json::Str(info.platform.clone())),
            ("abi".to_string(), pymz_util::Json::Int(info.abi as i64)),
            (
                "format".to_string(),
                pymz_util::Json::Str(format!("MZXL v{}", info.format_version)),
            ),
            ("payload_sha256".to_string(), pymz_util::Json::Str(info.payload_sha256.clone())),
            ("payload_bytes".to_string(), pymz_util::Json::Int(info.payload_size as i64)),
            ("export_count".to_string(), pymz_util::Json::Int(info.export_count as i64)),
        ]);
        println!("{}", json_dumps_sorted(&value));
        return Ok(0);
    }
    println!("{path}: MZX library container {} {}", info.name, info.version);
    println!("  format:    MZXL v{}, ABI v{}", info.format_version, info.abi);
    println!("  module:    {}", info.module);
    println!("  platform:  {}", info.platform);
    println!("  payload:   {} bytes, sha256 {}...", info.payload_size, &info.payload_sha256[..16]);
    Ok(0)
}

// ---------------------------------------------------------------- verify

fn command_verify(args: &[String]) -> Result<i32> {
    let flags = Flags::parse(args, &[])?;
    let path = PathBuf::from(flags.first_positional("path")?);
    if path.extension().map(|ext| ext == "mzx").unwrap_or(false) {
        match mzx_verify_file(&path) {
            Ok(info) => {
                println!(
                    "OK {}: MZXL v{} container {} {} ({}), ABI v{}, verified",
                    path.display(),
                    info.format_version,
                    info.name,
                    info.version,
                    info.platform,
                    info.abi
                );
                println!("   payload and container SHA-256 verified; no code executed");
                Ok(0)
            }
            Err(error) => {
                error(&error.message);
                Ok(2)
            }
        }
    } else {
        let manifest_path = pymz_core::find_manifest(&path)?;
        let errors = pymz_core::verify_manifest(&manifest_path);
        if !errors.is_empty() {
            println!("Verification FAILED:");
            for message in &errors {
                println!("  {message}");
            }
            return Ok(2);
        }
        let manifest = pymz_core::read_manifest(&manifest_path)?;
        let base = manifest_path.parent().unwrap_or_else(|| Path::new("."));
        let target_name = manifest.get("target").map(|value| value.str_field("name")).unwrap_or_default();
        let arch = match target_name.as_str() {
            "android-arm64" | "linux-aarch64" => "aarch64",
            _ => "x86-64",
        };
        if let Some(pymz_util::Json::Arr(modules)) = manifest.get("modules") {
            for entry in modules {
                let artifact_rel = entry.str_field("artifact");
                let artifact = base.join(&artifact_rel);
                let info = pymz_mzx::elf_check_file(&artifact, arch)
                    .map_err(|err| PymzError::new(format!("{artifact_rel}: {}", err.message)))?;
                println!("OK {artifact_rel} (machine {}, sha256 verified)", info.machine);
            }
        }
        if let Some(pymz_util::Json::Arr(data_files)) = manifest.get("data_files") {
            for entry in data_files {
                println!("OK {} (sha256 verified)", entry.str_field("path"));
            }
        }
        let modules = manifest.get("modules").and_then(|value| value.as_arr()).map(|items| items.len()).unwrap_or(0);
        let data_files = manifest.get("data_files").and_then(|value| value.as_arr()).map(|items| items.len()).unwrap_or(0);
        println!("Verified {modules} artifact(s), {data_files} data file(s).");
        Ok(0)
    }
}

// ------------------------------------------------------------------ info

fn command_info(args: &[String]) -> Result<i32> {
    let flags = Flags::parse(args, &[])?;
    let path = PathBuf::from(flags.first_positional("path")?);
    if path.extension().map(|ext| ext == "mzx").unwrap_or(false) {
        return inspect_mzx(&path, false);
    }
    let manifest_path = pymz_core::find_manifest(&path)?;
    let manifest = pymz_core::read_manifest(&manifest_path)?;
    let package = manifest.get("package");
    let name = package.map(|value| value.str_field("name")).unwrap_or_default();
    let module_count = package
        .and_then(|value| value.get("module_count"))
        .and_then(|value| value.as_i64())
        .unwrap_or(0);
    let data_file_count = package
        .and_then(|value| value.get("data_file_count"))
        .and_then(|value| value.as_i64())
        .unwrap_or(0);
    println!("Package:  {name} ({module_count} module(s), {data_file_count} data file(s))");
    println!("Mode:     {}", manifest.str_field("mode"));
    let target = manifest.get("target");
    println!(
        "Target:   {} ({})",
        target.map(|value| value.str_field("name")).unwrap_or_default(),
        target.map(|value| value.str_field("triple")).unwrap_or_default()
    );
    println!("Optimization: O{}", manifest.str_field("optimization"));
    println!("Pymz:     {}", manifest.str_field("pymz_version"));
    if let Some(compiler) = manifest.get("compiler") {
        println!(
            "Compiler: {} ({}, Python ABI {})",
            compiler.str_field("command"),
            compiler.str_field("toolchain"),
            compiler.str_field("python_abi")
        );
    }
    if let Some(pymz_util::Json::Arr(modules)) = manifest.get("modules") {
        for entry in modules {
            let module = entry.str_field("module");
            let dep_list: Vec<String> = manifest
                .get("dependencies")
                .and_then(|value| value.get(&module))
                .and_then(|value| value.as_arr())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let joined = if dep_list.is_empty() {
                "-".to_string()
            } else {
                dep_list.join(", ")
            };
            println!("  {module}  <-  {joined}");
        }
    }
    if let Some(external) = manifest.get("external") {
        let entries = external.entries();
        if !entries.is_empty() {
            let listing = entries
                .iter()
                .map(|(name, scope)| format!("{name} ({})", scope.as_str().unwrap_or("")))
                .collect::<Vec<String>>()
                .join(", ");
            println!("External dependencies: {listing}");
        }
    }
    Ok(0)
}

// ------------------------------------------------------------------ test

fn command_test(args: &[String]) -> Result<i32> {
    let flags = Flags::parse(args, &[])?;
    let path = PathBuf::from(flags.first_positional("path")?);
    if path.extension().map(|ext| ext == "mzx").unwrap_or(false) {
        let info = match mzx_verify_file(&path) {
            Ok(info) => info,
            Err(err) => {
                error(&err.message);
                return Ok(2);
            }
        };
        println!("container OK: {} {} ({})", info.name, info.version, info.platform);
        let machine = uname_short();
        let host = format!("{}-{}", machine.0, machine.1);
        if info.platform != host {
            println!(
                "PLATFORM MISMATCH: container is {}, host is {host}; the module would fail \
                 to load here (this is an expected cross-target check, not a corruption).",
                info.platform
            );
            return Ok(1);
        }
        println!("platform match: {host}");
        println!(
            "runtime import test not possible: MZX modules load inside the Mozhi runtime \
             (mz), which is not embedded in Pymz."
        );
        return Ok(0);
    }
    // Deployment tree: real import smoke test in a subprocess.
    let manifest_path = pymz_core::find_manifest(&path)?;
    let manifest = pymz_core::read_manifest(&manifest_path)?;
    let package = manifest.get("package").map(|value| value.str_field("name")).unwrap_or_default();
    let root = manifest_path.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
    let base = root.join(&package);
    let base = if base.is_dir() { base } else { root };
    let python = find_python();
    let code = format!(
        "import sys; sys.path.insert(0, {base:?}); import {package:?}; print('import OK', {package:?})"
    );
    let output = Command::new(python.as_deref().unwrap_or("python3"))
        .arg("-c")
        .arg(&code)
        .output()
        .map_err(|err| PymzError::new(format!("cannot run python: {err}")))?;
    print!("{}", String::from_utf8_lossy(&output.stdout));
    if !output.status.success() {
        eprintln!("{}", String::from_utf8_lossy(&output.stderr));
        println!(
            "import test FAILED: the deployment tree needs its dependency packages and a \
             matching CPython at runtime."
        );
        return Ok(2);
    }
    println!("Import test passed for the staged tree (root package only).");
    Ok(0)
}

fn uname_short() -> (String, String) {
    let system = Command::new("uname").arg("-s").output().ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|text| text.trim().to_lowercase())
        .unwrap_or_else(|| "unknown".to_string());
    let machine = Command::new("uname").arg("-m").output().ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|text| text.trim().to_lowercase())
        .unwrap_or_else(|| "unknown".to_string());
    let machine = match machine.as_str() {
        "arm64" => "aarch64".to_string(),
        "amd64" => "x86_64".to_string(),
        other => other.to_string(),
    };
    (system, machine)
}

fn find_python() -> Option<String> {
    for name in ["python3", "python"] {
        let path = std::env::var("PATH").unwrap_or_default();
        for directory in path.split(':') {
            if directory.is_empty() {
                continue;
            }
            let candidate = PathBuf::from(directory).join(name);
            if candidate.is_file() {
                return Some(candidate.display().to_string());
            }
        }
    }
    None
}

// --------------------------------------------------------- dependencies

fn command_dependencies(args: &[String]) -> Result<i32> {
    let flags = Flags::parse(args, &[])?;
    let input = flags.first_positional("input")?;
    if input.ends_with(".mzx") {
        let info = mzx_verify_file(Path::new(&input))?;
        println!(
            "{} {}: MZX library module ({})",
            info.name, info.version, info.platform
        );
        return Ok(0);
    }
    let path = PathBuf::from(&input);
    if path.is_dir() || path.is_file() {
        let package = pymz_parser::discover(&path)?;
        let resolved = pymz_parser::resolve_package_imports(&package);
        println!("Package: {}", package.name);
        for (name, result) in &resolved {
            println!("  {name}");
            for target in &result.internal {
                println!("    -> {target}");
            }
            for (external, scope) in &result.external {
                println!("    ?? {external} ({scope})");
            }
        }
        return Ok(0);
    }
    Err(PymzError::new(format!("input not found: {input}")))
}

// ----------------------------------------------------------------- clean

fn command_clean() -> i32 {
    let mut removed: Vec<&str> = Vec::new();
    for name in ["build", "dist"] {
        let directory = Path::new(name);
        if directory.is_dir() {
            if fs::remove_dir_all(directory).is_ok() {
                removed.push(name);
            }
        }
    }
    if removed.is_empty() {
        println!("Nothing to clean.");
    } else {
        println!("Removed: {}", removed.join(", "));
    }
    0
}

// ----------------------------------------------------------------- cache

fn command_cache(args: &[String]) -> Result<i32> {
    if args.is_empty() {
        return Err(PymzError::new(
            "usage: pymz cache <stats|clear>".to_string(),
        ));
    }
    match args[0].as_str() {
        "stats" => {
            let cache = pymz_cache::BuildCache::new(false);
            let stats = cache.stats();
            println!("Cache directory: {}", stats.directory);
            println!("Entries:         {}", stats.entries);
            println!("Size:            {:.2} MiB", stats.bytes as f64 / (1024.0 * 1024.0));
            println!(
                "Hits/misses are per build run; run `pymz build` and check its summary line \
                 for current-build statistics."
            );
            Ok(0)
        }
        "clear" => {
            let cache = pymz_cache::BuildCache::new(false);
            let removed = cache.clear()?;
            println!("Removed {removed} cached artifact(s) from {}.", cache.root().display());
            Ok(0)
        }
        other => Err(PymzError::new(format!("unknown cache command {other:?}"))),
    }
}

// ------------------------------------------------------------- benchmark

fn command_benchmark(args: &[String]) -> Result<i32> {
    let flags = Flags::parse(
        args,
        &["sizes", "modules", "cc", "python-include", "target-triple", "jobs"],
    )?;
    let sizes: Vec<String> = flags
        .value("sizes")
        .unwrap_or("small,medium,large")
        .split(',')
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect();
    let module_override: Option<usize> = match flags.value("modules") {
        Some(text) => Some(text.parse::<usize>().map_err(|_| {
            PymzError::new(format!("invalid --modules value: {text:?}"))
        })?),
        None => None,
    };
    let report = benchmark::run_benchmark(
        &sizes,
        module_override,
        flags.value("cc").map(str::to_string),
        flags.path("python-include"),
        flags.value("target-triple").map(str::to_string),
        flags.value("jobs").unwrap_or("auto").to_string(),
    )?;
    if flags.on("json") {
        println!("{}", json_dumps_sorted(&report));
    } else {
        print!("{}", benchmark::format_report(&report));
    }
    Ok(0)
}

mod benchmark;

// ------------------------------------------------------------ PyPI (Phase 6)

fn command_analyze(args: &[String]) -> Result<i32> {
    let flags = Flags::parse(args, &["target", "version", "extras", "python-version"])?;
    let input = flags.first_positional("input")?;
    let mut options = pymz_pypi::ConvertOptions::default();
    options.input = input;
    options.target_name = flags
        .value("target")
        .map(str::to_string)
        .unwrap_or_else(|| "linux-aarch64".to_string());
    options.pin_version = flags.value("version").map(str::to_string);
    options.python_version = flags
        .value("python-version")
        .map(str::to_string)
        .unwrap_or_else(|| default_python_version());
    let result = pymz_pypi::analyze_input(&options)?;
    if flags.on("json") {
        let report = result.compatibility_report(&options.target_name, "analysis");
        println!("{}", json_dumps_sorted(&report));
        return Ok(0);
    }
    println!("Package:            {}", result.name);
    if let Some(version) = &result.version {
        println!("Selected version:   {version}");
    }
    println!("Target:             {}", options.target_name);
    println!("Dependencies:       {}", result.dependency_count);
    println!("Native extensions:  {}", result.native_extension_count);
    println!();
    println!("Packages:");
    for package in &result.packages {
        println!("  {}=={}  [{}]", package.name, package.version, package.file_kind);
    }
    if !result.problems.is_empty() {
        println!();
        println!("Problems (not skipped silently):");
        for problem in &result.problems {
            println!("  {problem}");
        }
    }
    println!();
    println!("Runtime-free MZX status: pending (no honest payload path for CPython-dependent packages yet)");
    Ok(0)
}

fn command_convert(args: &[String]) -> Result<i32> {
    let flags = Flags::parse(
        args,
        &[
            "target", "mode", "format", "version", "output", "out-dir", "extras",
            "python-version", "cc", "python-include", "sysroot", "optimize",
        ],
    )?;
    let input = flags.first_positional("input")?;
    let mut options = pymz_pypi::ConvertOptions::default();
    options.input = input;
    options.target_name = flags
        .value("target")
        .map(str::to_string)
        .unwrap_or_else(|| "linux-aarch64".to_string());
    options.mode = flags.value("mode").unwrap_or("hybrid").to_string();
    options.fmt = flags.value("format").unwrap_or("native").to_string();
    if !CONVERT_MODES.contains(&options.mode.as_str()) {
        return Err(PymzError::new(format!(
            "argument --mode: invalid choice: {:?}",
            options.mode
        )));
    }
    options.pin_version = flags.value("version").map(str::to_string);
    options.out_dir = flags.path("out-dir").unwrap_or_else(|| PathBuf::from("dist"));
    options.python_version = flags
        .value("python-version")
        .map(str::to_string)
        .unwrap_or_else(default_python_version);

    println!("Pymz Converter");
    println!("--------------");
    println!("Input:   {}", options.input);
    let target = get_target(&options.target_name).map_err(PymzError::new)?;
    println!("Target:  {} ({})", target.label, target.name);
    println!("Mode:    {}", options.mode);
    println!("Format:  {}", options.fmt);
    println!();
    let report = pymz_pypi::convert(&options, &|message| println!("{message}"))?;
    println!();
    println!("Conversion report");
    println!("-----------------");
    println!("Package:            {}", report.get("package").and_then(|v| v.as_str()).unwrap_or(""));
    if let Some(version) = report.get("version").and_then(|v| v.as_str()) {
        println!("Version:            {version}");
    }
    println!("Dependencies:       {}", report.get("dependency_count").and_then(|v| v.as_i64()).unwrap_or(0));
    println!("Mode:               {}", report.get("mode").and_then(|v| v.as_str()).unwrap_or(""));
    println!("Target:             {}", report.get("target").and_then(|v| v.as_str()).unwrap_or(""));
    println!("Output:             {}", report.get("output").and_then(|v| v.as_str()).unwrap_or(""));
    println!("Verification:       {}", report.get("verification").and_then(|v| v.as_str()).unwrap_or(""));
    println!();
    println!("Conversion completed.");
    Ok(0)
}

fn default_python_version() -> String {
    find_python()
        .and_then(|python| {
            let output = Command::new(python)
                .args(["-c", "import sys; print('%d.%d' % sys.version_info[:2])"])
                .output()
                .ok();
            output
                .filter(|result| result.status.success())
                .map(|result| String::from_utf8_lossy(&result.stdout).trim().to_string())
        })
        .unwrap_or_else(|| "3.11".to_string())
}

// shared helpers used by tests
#[allow(dead_code)]
fn parse_json(text: &str) -> Result<pymz_util::Json> {
    json_parse(text)
}
