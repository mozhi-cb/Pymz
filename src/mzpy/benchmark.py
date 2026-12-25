"""Build performance benchmark with honest, live measurements.

Generates synthetic Python packages (small/medium/large), builds them
with the real pipeline under different configurations, and measures
wall-clock stage times, peak RSS, and artifact sizes. Nothing is
simulated or extrapolated: every number printed was measured on the
machine that ran the benchmark, with the toolchain actually available
(stub compilers are labeled as such because their compile timings are
not representative of a real C++ toolchain).
"""

from __future__ import annotations

import shutil
import time
from dataclasses import dataclass, field
from pathlib import Path

from .backend import BuildError
from .builder import BuildOptions, BuildResult, build_package
from .cache import cache_root, measure_peak_rss_kb, resolve_jobs
from .toolchain import lld_available

SIZES = {"small": 5, "medium": 20, "large": 50}


class BenchmarkError(RuntimeError):
    pass


def _module_source(index: int, total: int) -> str:
    dependency = f"from .mod_{(index + 1) % total} import helper\n" if total > 1 else ""
    body = "\n".join(
        f"def fn_{fn}(x, y):\n"
        f"    return x * {fn} + y\n"
        for fn in range(6)
    )
    return f'"""Synthetic benchmark module {index}."""\n{dependency}\n\ndef helper(x):\n    return x + {index}\n\n{body}\n'


def generate_package(root: Path, module_count: int) -> Path:
    """Create a synthetic package with *module_count* interlinked modules."""
    name = f"bench{module_count}"
    package_dir = root / name
    package_dir.mkdir(parents=True, exist_ok=True)
    (package_dir / "__init__.py").write_text(
        f'"""Synthetic benchmark package with {module_count} modules."""\n',
        encoding="utf-8",
    )
    for index in range(module_count):
        (package_dir / f"mod_{index}.py").write_text(
            _module_source(index, module_count), encoding="utf-8"
        )
    return package_dir


@dataclass
class RunResult:
    label: str
    ok: bool
    total_seconds: float = 0.0
    stages: dict = field(default_factory=dict)
    cache_hits: int = 0
    cache_misses: int = 0
    jobs: int = 1
    peak_rss_kb: int = 0
    artifact_bytes: int = 0
    error: str = ""


def _tree_size(path: Path) -> int:
    return sum(item.stat().st_size for item in path.rglob("*") if item.is_file())


def _run_build(
    source: Path,
    *,
    jobs: int | str,
    use_cache: bool,
    out_dir: Path,
    work_dir: Path,
    compiler: str | None,
    python_include: Path | None,
    target_name: str = "linux-aarch64",
    target_triple: str | None = None,
    quiet: bool = True,
) -> tuple[RunResult, BuildResult | None]:
    rss_before = measure_peak_rss_kb()
    started = time.perf_counter()
    try:
        result = build_package(
            BuildOptions(
                source=source,
                target_name=target_name,
                mode="native",
                fmt="native",
                optimization="2",
                out_dir=out_dir,
                work_dir=work_dir,
                compiler=compiler,
                python_include=python_include,
                target_triple=target_triple,
                jobs=jobs,
                use_cache=use_cache,
            ),
            progress=None,
            log=None if quiet else print,
        )
    except (BuildError, ValueError, OSError) as exc:  # reported, never swallowed
        return RunResult(
            label="", ok=False, peak_rss_kb=measure_peak_rss_kb(), error=str(exc)
        ), None
    elapsed = time.perf_counter() - started
    timings = result.timings
    run = RunResult(
        label="",
        ok=True,
        total_seconds=elapsed,
        stages={
            "analyze": round(timings.analyze, 4),
            "resolve": round(timings.resolve, 4),
            "codegen": round(timings.generate, 4),
            "compile": round(timings.compile, 4),
            "package": round(timings.package, 4),
            "verify": round(timings.verify, 4),
            "measured_total": round(timings.total, 4),
        },
        cache_hits=result.cache_hits,
        cache_misses=result.cache_misses,
        jobs=result.jobs,
        peak_rss_kb=max(measure_peak_rss_kb(), rss_before),
        artifact_bytes=_tree_size(out_dir),
    )
    return run, result


def _stub_needed(compiler: str | None) -> bool:
    """True when no real C++ compiler is available for the benchmark."""
    if compiler:
        return False
    return shutil.which("c++") is None and shutil.which("g++") is None


def run_benchmark(
    *,
    sizes: tuple[str, ...] = ("small", "medium", "large"),
    module_override: int | None = None,
    compiler: str | None = None,
    python_include: Path | None = None,
    target_triple: str | None = None,
    jobs: str = "auto",
    workspace: Path | None = None,
) -> dict:
    """Run the benchmark matrix; returns a machine-readable report."""
    import tempfile

    if not sizes:
        raise BenchmarkError("No benchmark sizes requested.")
    temporary = workspace is None
    root = workspace or Path(tempfile.mkdtemp(prefix="pymz-bench-"))
    root.mkdir(parents=True, exist_ok=True)
    jobs_value = resolve_jobs(jobs)
    results: list[dict] = []

    try:
        for size in sizes:
            module_count = module_override or SIZES.get(size)
            if module_count is None:
                raise BenchmarkError(f"Unknown benchmark size {size!r}.")
            package = generate_package(root / "src", module_count)
            scenario_dir = root / "runs" / f"{size}-{module_count}"

            # 1. baseline: sequential, cache disabled
            baseline, _ = _run_build(
                package, jobs=1, use_cache=False,
                out_dir=scenario_dir / "dist-baseline",
                work_dir=scenario_dir / "build-baseline",
                compiler=compiler, python_include=python_include,
                target_triple=target_triple,
            )
            baseline.label = "baseline (sequential, no cache)"
            # 2. parallel
            parallel, _ = _run_build(
                package, jobs=jobs_value, use_cache=False,
                out_dir=scenario_dir / "dist-parallel",
                work_dir=scenario_dir / "build-parallel",
                compiler=compiler, python_include=python_include,
                target_triple=target_triple,
            )
            parallel.label = f"parallel (jobs={jobs_value}, no cache)"
            # 3. cold cache (populates), then 4. warm incremental rebuild
            cold, _ = _run_build(
                package, jobs=jobs_value, use_cache=True,
                out_dir=scenario_dir / "dist-cached",
                work_dir=scenario_dir / "build-cached",
                compiler=compiler, python_include=python_include,
                target_triple=target_triple,
            )
            cold.label = "cached cold build"
            warm, _ = _run_build(
                package, jobs=jobs_value, use_cache=True,
                out_dir=scenario_dir / "dist-cached",
                work_dir=scenario_dir / "build-cached",
                compiler=compiler, python_include=python_include,
                target_triple=target_triple,
            )
            warm.label = "cached warm rebuild (incremental)"
            # 5. one changed module only (incremental invalidation)
            modules = sorted(package.glob("mod_*.py"))
            if modules:
                modules[0].write_text(
                    modules[0].read_text(encoding="utf-8") + "\ndef extra(x):\n    return x\n",
                    encoding="utf-8",
                )
            incremental, _ = _run_build(
                package, jobs=jobs_value, use_cache=True,
                out_dir=scenario_dir / "dist-cached",
                work_dir=scenario_dir / "build-cached",
                compiler=compiler, python_include=python_include,
                target_triple=target_triple,
            )
            incremental.label = "incremental (1 of N modules changed)"

            results.append({
                "size": size,
                "modules": module_count,
                "runs": [
                    run.__dict__ for run in
                    (baseline, parallel, cold, warm, incremental)
                ],
            })
    finally:
        if temporary:
            shutil.rmtree(root, ignore_errors=True)

    return {
        "schema": "pymz-benchmark/1",
        "jobs": jobs_value,
        "compiler_stub": _stub_needed(compiler),
        "lld_available": lld_available(),
        "cache_directory": str(cache_root()),
        "note": (
            "All values are live measurements from this machine. When "
            "compiler_stub is true the C++ compiler is a stub that copies a "
            "prebuilt ELF, so compile-stage timings measure orchestration "
            "overhead only, not real code generation."
        ),
        "workloads": results,
    }


def format_report(report: dict) -> str:
    """Human-readable benchmark table."""
    lines: list[str] = []
    lines.append("Pymz Build Benchmark")
    lines.append("====================")
    lines.append(f"Parallel jobs: {report['jobs']}")
    stub = report.get("compiler_stub")
    lines.append(
        "C++ compiler: " + ("stub (compile timings not representative)" if stub
                            else "real toolchain")
    )
    lines.append(f"LLD available: {report.get('lld_available')}")
    lines.append("")
    for workload in report["workloads"]:
        lines.append(
            f"[{workload['size']}] {workload['modules']} modules"
        )
        header = f"  {'scenario':45s} {'total s':>8s} {'codegen':>8s} {'compile':>8s} {'cache':>9s} {'peak MiB':>9s}"
        lines.append(header)
        for run in workload["runs"]:
            stages = run.get("stages") or {}
            cache = f"{run.get('cache_hits', 0)}/{run.get('cache_misses', 0)}"
            rss = run.get("peak_rss_kb", 0) / 1024.0
            lines.append(
                f"  {run['label']:45s} {run['total_seconds']:8.2f} "
                f"{stages.get('codegen', 0.0):8.2f} {stages.get('compile', 0.0):8.2f} "
                f"{cache:>9s} {rss:9.1f}"
            )
            if not run.get("ok"):
                lines.append(f"    ERROR: {run.get('error')}")
        lines.append("")
    lines.append("Measurements are live and machine-specific; rerun with")
    lines.append("`pymz benchmark --json` for machine-readable output.")
    return "\n".join(lines)
