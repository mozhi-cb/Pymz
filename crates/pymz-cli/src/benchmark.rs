//! `pymz benchmark` — real, measured build performance runs.
//!
//! Synthetic packages (small/medium/large) built by the native engine
//! under sequential / parallel / cached / incremental configurations,
//! with per-stage timings, cache hit/miss counts, peak RSS, and artifact
//! sizes. All numbers are live measurements from the machine running
//! the benchmark; stub compilers (no real C++ toolchain) are labeled as
//! such because their compile timings are not representative.

use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::time::Instant;

use pymz_cache::measure_peak_rss_kb;
use pymz_core::build_package;
use pymz_core::BuildOptions;
use pymz_util::Json;

fn size_modules(size: &str) -> Option<usize> {
    match size {
        "small" => Some(5),
        "medium" => Some(20),
        "large" => Some(50),
        _ => None,
    }
}

fn module_source(index: usize, total: usize) -> String {
    let dependency = if total > 1 {
        format!("from .mod_{} import helper\n", (index + 1) % total)
    } else {
        String::new()
    };
    let mut body = String::new();
    for function in 0..6 {
        body.push_str(&format!("def fn_{function}(x, y):\n    return x * {function} + y\n"));
    }
    format!(
        "\"\"\"Synthetic benchmark module {index}.\"\"\"\n{dependency}\ndef helper(x):\n    return x + {index}\n\n{body}"
    )
}

fn generate_package(root: &Path, module_count: usize) -> PathBuf {
    let name = format!("bench{module_count}");
    let package_dir = root.join(&name);
    fs::create_dir_all(&package_dir).expect("create benchmark package");
    fs::write(
        package_dir.join("__init__.py"),
        format!("\"\"\"Synthetic benchmark package with {module_count} modules.\"\"\"\n"),
    )
    .expect("write __init__");
    for index in 0..module_count {
        fs::write(
            package_dir.join(format!("mod_{index}.py")),
            module_source(index, module_count),
        )
        .expect("write module");
    }
    package_dir
}

fn tree_size(path: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            let item = entry.path();
            if item.is_dir() {
                total += tree_size(&item);
            } else if let Ok(metadata) = item.metadata() {
                total += metadata.len();
            }
        }
    } else if let Ok(metadata) = path.metadata() {
        total = metadata.len();
    }
    total
}

struct RunResult {
    label: String,
    ok: bool,
    total_seconds: f64,
    stages: Vec<(&'static str, f64)>,
    cache_hits: u64,
    cache_misses: u64,
    jobs: usize,
    peak_rss_kb: u64,
    artifact_bytes: u64,
    error: String,
}

fn run_build(
    source: &Path,
    jobs: usize,
    use_cache: bool,
    out_dir: &Path,
    work_dir: &Path,
    compiler: Option<&str>,
    python_include: Option<&Path>,
    target_triple: Option<&str>,
) -> RunResult {
    let rss_before = measure_peak_rss_kb();
    let started = Instant::now();
    let options = BuildOptions {
        source: source.to_path_buf(),
        target_name: "linux-aarch64".to_string(),
        mode: "native".to_string(),
        fmt: "native".to_string(),
        optimization: "2".to_string(),
        out_dir: out_dir.to_path_buf(),
        work_dir: work_dir.to_path_buf(),
        compiler: compiler.map(str::to_string),
        target_triple: target_triple.map(str::to_string),
        sysroot: None,
        python_include: python_include.map(Path::to_path_buf),
        jobs: jobs.to_string(),
        use_cache,
        debug_info: false,
    };
    match build_package(&options, None, None) {
        Ok(result) => {
            let elapsed = started.elapsed().as_secs_f64();
            let timings = result.timings;
            RunResult {
                label: String::new(),
                ok: true,
                total_seconds: elapsed,
                stages: vec![
                    ("analyze", timings.analyze),
                    ("resolve", timings.resolve),
                    ("codegen", timings.generate),
                    ("compile", timings.compile),
                    ("package", timings.package),
                    ("verify", timings.verify),
                    ("measured_total", timings.total),
                ],
                cache_hits: result.cache_hits,
                cache_misses: result.cache_misses,
                jobs: result.jobs,
                peak_rss_kb: measure_peak_rss_kb().max(rss_before),
                artifact_bytes: tree_size(out_dir),
                error: String::new(),
            }
        }
        Err(error) => RunResult {
            label: String::new(),
            ok: false,
            total_seconds: started.elapsed().as_secs_f64(),
            stages: Vec::new(),
            cache_hits: 0,
            cache_misses: 0,
            jobs: 1,
            peak_rss_kb: measure_peak_rss_kb().max(rss_before),
            artifact_bytes: 0,
            error: error.message,
        },
    }
}

fn stub_needed(compiler: Option<&str>) -> bool {
    if compiler.is_some() {
        return false;
    }
    let path = std::env::var("PATH").unwrap_or_default();
    !path.split(':').any(|directory| {
        !directory.is_empty()
            && (PathBuf::from(directory).join("c++").is_file()
                || PathBuf::from(directory).join("g++").is_file())
    })
}

/// Run the benchmark matrix; returns the `pymz-benchmark/1` report.
#[allow(clippy::too_many_arguments)]
pub fn run_benchmark(
    sizes: &[String],
    module_override: Option<usize>,
    compiler: Option<String>,
    python_include: Option<PathBuf>,
    target_triple: Option<String>,
    jobs: String,
) -> Result<Json, pymz_util::PymzError> {
    if sizes.is_empty() {
        return Err(pymz_util::PymzError::new("No benchmark sizes requested.".to_string()));
    }
    let root = std::env::temp_dir().join("pymz-benchmark");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root)?;
    let jobs_value = pymz_config::resolve_jobs(&jobs)
        .map_err(pymz_util::PymzError::new)?;

    let mut workloads: Vec<Json> = Vec::new();
    for size in sizes {
        // Mirrors the Python reference: a zero override falls back to
        // the size default.
        let module_override = module_override.filter(|count| *count > 0);
        let module_count = match module_override {
            Some(count) => count,
            None => size_modules(size).ok_or_else(|| {
                pymz_util::PymzError::new(format!("Unknown benchmark size {size:?}."))
            })?,
        };
        let package = generate_package(&root.join("src"), module_count);
        let scenario = root.join("runs").join(format!("{size}-{module_count}"));

        let mut runs: Vec<RunResult> = Vec::new();
        let mut result = run_build(
            &package,
            1,
            false,
            &scenario.join("dist-baseline"),
            &scenario.join("build-baseline"),
            compiler.as_deref(),
            python_include.as_deref(),
            target_triple.as_deref(),
        );
        result.label = "baseline (sequential, no cache)".to_string();
        runs.push(result);

        let mut result = run_build(
            &package,
            jobs_value,
            false,
            &scenario.join("dist-parallel"),
            &scenario.join("build-parallel"),
            compiler.as_deref(),
            python_include.as_deref(),
            target_triple.as_deref(),
        );
        result.label = format!("parallel (jobs={jobs_value}, no cache)");
        runs.push(result);

        let mut result = run_build(
            &package,
            jobs_value,
            true,
            &scenario.join("dist-cached"),
            &scenario.join("build-cached"),
            compiler.as_deref(),
            python_include.as_deref(),
            target_triple.as_deref(),
        );
        result.label = "cached cold build".to_string();
        runs.push(result);

        let mut result = run_build(
            &package,
            jobs_value,
            true,
            &scenario.join("dist-cached"),
            &scenario.join("build-cached"),
            compiler.as_deref(),
            python_include.as_deref(),
            target_triple.as_deref(),
        );
        result.label = "cached warm rebuild (incremental)".to_string();
        runs.push(result);

        // Touch exactly one module for the incremental scenario.
        let modules = sorted_modules(&package);
        if let Some(first) = modules.first() {
            let text = fs::read_to_string(first).unwrap_or_default();
            let _ = fs::write(first, format!("{text}\ndef extra(x):\n    return x\n"));
        }
        let mut result = run_build(
            &package,
            jobs_value,
            true,
            &scenario.join("dist-cached"),
            &scenario.join("build-cached"),
            compiler.as_deref(),
            python_include.as_deref(),
            target_triple.as_deref(),
        );
        result.label = format!("incremental (1 of N modules changed)");
        runs.push(result);

        let runs_json: Vec<Json> = runs
            .iter()
            .map(|run| {
                Json::Obj(vec![
                    ("label".to_string(), Json::Str(run.label.clone())),
                    ("ok".to_string(), Json::Bool(run.ok)),
                    ("total_seconds".to_string(), Json::Float(round4(run.total_seconds))),
                    (
                        "stages".to_string(),
                        Json::Obj(
                            run.stages
                                .iter()
                                .map(|(key, value)| (key.to_string(), Json::Float(round4(*value))))
                                .collect(),
                        ),
                    ),
                    ("cache_hits".to_string(), Json::Int(run.cache_hits as i64)),
                    ("cache_misses".to_string(), Json::Int(run.cache_misses as i64)),
                    ("jobs".to_string(), Json::Int(run.jobs as i64)),
                    ("peak_rss_kb".to_string(), Json::Int(run.peak_rss_kb as i64)),
                    ("artifact_bytes".to_string(), Json::Int(run.artifact_bytes as i64)),
                    ("error".to_string(), Json::Str(run.error.clone())),
                ])
            })
            .collect();
        workloads.push(Json::Obj(vec![
            ("size".to_string(), Json::Str(size.clone())),
            ("modules".to_string(), Json::Int(module_count as i64)),
            ("runs".to_string(), Json::Arr(runs_json)),
        ]));
    }
    let _ = fs::remove_dir_all(&root);

    Ok(Json::Obj(vec![
        ("schema".to_string(), Json::Str("pymz-benchmark/1".to_string())),
        ("jobs".to_string(), Json::Int(jobs_value as i64)),
        ("compiler_stub".to_string(), Json::Bool(stub_needed(compiler.as_deref()))),
        (
            "lld_available".to_string(),
            Json::Bool(pymz_toolchain::lld_available()),
        ),
        (
            "cache_directory".to_string(),
            Json::Str(pymz_cache::cache_root().display().to_string()),
        ),
        (
            "note".to_string(),
            Json::Str(
                "All values are live measurements from this machine. When compiler_stub is \
                 true the C++ compiler is a stub that copies a prebuilt ELF, so \
                 compile-stage timings measure orchestration overhead only, not real code \
                 generation."
                    .to_string(),
            ),
        ),
        ("workloads".to_string(), Json::Arr(workloads)),
    ]))
}

fn round4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

fn sorted_modules(package: &Path) -> Vec<PathBuf> {
    let mut modules: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(package) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .file_name()
                    .map(|name| name.to_string_lossy().starts_with("mod_"))
                    .unwrap_or(false)
            {
                modules.push(path);
            }
        }
    }
    modules.sort();
    modules
}

/// Human-readable benchmark table.
pub fn format_report(report: &Json) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push("Pymz Build Benchmark".to_string());
    lines.push("====================".to_string());
    lines.push(format!(
        "Parallel jobs: {}",
        report.get("jobs").and_then(Json::as_i64).unwrap_or(0)
    ));
    let stub = report.get("compiler_stub").and_then(|value| match value {
        Json::Bool(value) => Some(*value),
        _ => None,
    });
    lines.push(format!(
        "C++ compiler: {}",
        match stub {
            Some(true) => "stub (compile timings not representative)".to_string(),
            _ => "real toolchain".to_string(),
        }
    ));
    lines.push(format!(
        "LLD available: {}",
        match report.get("lld_available") {
            Some(Json::Bool(true)) => "true",
            Some(Json::Bool(false)) => "false",
            _ => "unknown",
        }
    ));
    lines.push(String::new());
    if let Some(workloads) = report.get("workloads").and_then(Json::as_arr) {
        for workload in workloads {
            lines.push(format!(
                "[{}] {} modules",
                workload.str_field("size"),
                workload.get("modules").and_then(Json::as_i64).unwrap_or(0)
            ));
            lines.push(format!(
                "  {:45} {:>8} {:>8} {:>8} {:>9} {:>9}",
                "scenario", "total s", "codegen", "compile", "cache", "peak MiB"
            ));
            if let Some(runs) = workload.get("runs").and_then(Json::as_arr) {
                for run in runs {
                    let stages = run.get("stages");
                    let codegen = stages
                        .and_then(|value| value.get("codegen"))
                        .and_then(Json::as_f64)
                        .unwrap_or(0.0);
                    let compile = stages
                        .and_then(|value| value.get("compile"))
                        .and_then(Json::as_f64)
                        .unwrap_or(0.0);
                    let cache = format!(
                        "{}/{}",
                        run.get("cache_hits").and_then(Json::as_i64).unwrap_or(0),
                        run.get("cache_misses").and_then(Json::as_i64).unwrap_or(0)
                    );
                    let rss = run.get("peak_rss_kb").and_then(Json::as_i64).unwrap_or(0) as f64 / 1024.0;
                    lines.push(format!(
                        "  {:45} {:8.2} {:8.2} {:8.2} {:>9} {:9.1}",
                        run.str_field("label"),
                        run.get("total_seconds")
                            .and_then(Json::as_f64)
                            .unwrap_or(0.0),
                        codegen,
                        compile,
                        cache,
                        rss
                    ));
                    if run.get("ok") != Some(&Json::Bool(true)) {
                        lines.push(format!("    ERROR: {}", run.str_field("error")));
                    }
                }
            }
            lines.push(String::new());
        }
    }
    lines.push("Measurements are live and machine-specific; rerun with".to_string());
    lines.push("`pymz benchmark --json` for machine-readable output.".to_string());
    format!("{}\n", lines.join("\n"))
}
