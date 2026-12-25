"""Pymz command-line interface."""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
from pathlib import Path

from . import __version__
from .analyzer import parse_file, report_dict
from .backend import BuildError
from .builder import BuildOptions, build_package
from .convert import ConvertError, ConvertOptions, convert
from .convert import analyze as analyze_input
from .elfinfo import validate_artifact
from .features import scan_tree
from .graph import build_graph
from .imports import extract_imports, resolve_package_imports
from .manifest import (
    ManifestError,
    find_manifest,
    read_manifest,
    sha256_file,
    verify_manifest,
)
from .mzx import is_container, read_container
from .packages import PackageError, discover
from .pypi import PyPIError
from .targets import TARGET_ALIASES, TARGETS, default_host_target, get_target

TARGET_CHOICES = sorted(TARGETS) + sorted(TARGET_ALIASES)


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="pymz")
    parser.add_argument("--version", action="version", version=f"%(prog)s {__version__}")
    commands = parser.add_subparsers(dest="command", required=True)

    inspect = commands.add_parser(
        "inspect", help="Analyze a Python package, module, or MZX container."
    )
    inspect.add_argument("path", type=Path)
    inspect.add_argument("--json", action="store_true")

    build = commands.add_parser(
        "build", help="Build a Python package or module as native extensions."
    )
    build.add_argument("source", type=Path)
    build.add_argument(
        "--target", choices=TARGET_CHOICES,
        help="Target (default: host platform when it is supported).",
    )
    build.add_argument(
        "--mode", default="native",
        choices=["native", "embedded", "restricted", "fast", "release", "debug",
                 "portable"],
        help="Runtime mode, or a build profile: fast (native + O1 + cache), "
             "release (native + O2), debug (native + O0 + -g), "
             "portable (runtime-free, pending).",
    )
    build.add_argument(
        "--format", choices=["native", "mzx", "bin"], default="native",
        help="Output format (default: native deployment tree).",
    )
    build.add_argument("--out-dir", type=Path, default=Path("dist"))
    build.add_argument("--cc")
    build.add_argument("--target-triple")
    build.add_argument("--sysroot", type=Path)
    build.add_argument("--python-include", type=Path)
    build.add_argument(
        "-O", "--optimize", default=None, choices=["0", "1", "2", "3", "s"],
        help="Native optimization level (default depends on the mode/profile).",
    )
    build.add_argument(
        "-j", "--jobs", default="auto", metavar="N|auto",
        help="Parallel module compilation jobs (default: auto, CPU count "
             "capped at 8 to protect constrained environments).",
    )
    build.add_argument(
        "--cache", dest="use_cache", action="store_true", default=True,
        help="Use the content-addressed artifact cache (default).",
    )
    build.add_argument(
        "--no-cache", dest="use_cache", action="store_false",
        help="Disable the artifact cache for this build.",
    )

    convert_cmd = commands.add_parser(
        "convert", help="Convert a PyPI project, name, or local artifact."
    )
    convert_cmd.add_argument("input", metavar="input")
    convert_cmd.add_argument(
        "--target", choices=TARGET_CHOICES, default="linux-aarch64",
    )
    convert_cmd.add_argument(
        "--mode", choices=["native", "hybrid", "portable"], default="hybrid",
        help="native: compile from source; hybrid: verified wheel repackage; "
             "portable: runtime-free MZX (pending).",
    )
    convert_cmd.add_argument(
        "--format", choices=["native", "mzx"], default="native",
    )
    convert_cmd.add_argument("--version", dest="pin_version")
    convert_cmd.add_argument("-o", "--output", type=Path)
    convert_cmd.add_argument("--out-dir", type=Path, default=Path("dist"))
    convert_cmd.add_argument("--extras", default="", help="comma-separated extras")
    convert_cmd.add_argument("--vendor-deps", action="store_true",
                             help="stage dependency wheels into the tree too")
    convert_cmd.add_argument("--python-version", default=None,
                             help="target CPython version (default: this one)")
    convert_cmd.add_argument("--cc")
    convert_cmd.add_argument("--python-include", type=Path)
    convert_cmd.add_argument("--sysroot", type=Path)
    convert_cmd.add_argument("-O", "--optimize", default="3",
                             choices=["0", "1", "2", "3", "s"])

    analyze_cmd = commands.add_parser(
        "analyze", help="Analyze a PyPI input: versions, wheels, dependency graph."
    )
    analyze_cmd.add_argument("input", metavar="input")
    analyze_cmd.add_argument("--target", choices=TARGET_CHOICES, default="linux-aarch64")
    analyze_cmd.add_argument("--version", dest="pin_version")
    analyze_cmd.add_argument("--extras", default="")
    analyze_cmd.add_argument("--python-version", default=None)
    analyze_cmd.add_argument("--json", action="store_true")

    verify = commands.add_parser("verify", help="Verify a build output or MZX container.")
    verify.add_argument("path", type=Path)

    info = commands.add_parser("info", help="Show build or package information.")
    info.add_argument("path", type=Path)

    test_cmd = commands.add_parser(
        "test", help="Compatibility test: verify an MZX container or import a build."
    )
    test_cmd.add_argument("path", type=Path)

    dependencies_cmd = commands.add_parser(
        "dependencies", help="Show the dependency graph of an input or build."
    )
    dependencies_cmd.add_argument("input", metavar="input")
    dependencies_cmd.add_argument("--target", choices=TARGET_CHOICES,
                                  default="linux-aarch64")
    dependencies_cmd.add_argument("--version", dest="pin_version")

    cache_cmd = commands.add_parser(
        "cache", help="Inspect or clear the Pymz build cache."
    )
    cache_sub = cache_cmd.add_subparsers(dest="cache_command", required=True)
    cache_sub.add_parser("stats", help="Show cache entry/size/hit statistics.")
    cache_sub.add_parser("clear", help="Delete all cached build artifacts.")

    benchmark_cmd = commands.add_parser(
        "benchmark", help="Measure build performance on synthetic packages."
    )
    benchmark_cmd.add_argument(
        "--sizes", default="small,medium,large",
        help="Comma-separated workload sizes (default: small,medium,large).",
    )
    benchmark_cmd.add_argument("--modules", type=int, default=None,
                               help="Override the module count (single size).")
    benchmark_cmd.add_argument("--cc", help="Compiler for the benchmark builds.")
    benchmark_cmd.add_argument("--python-include", type=Path)
    benchmark_cmd.add_argument(
        "--target-triple",
        help="Target triple when cross compiling (e.g. aarch64-linux-gnu).",
    )
    benchmark_cmd.add_argument("--jobs", default="auto")
    benchmark_cmd.add_argument("--json", action="store_true")
    benchmark_cmd.add_argument("--keep", action="store_true",
                               help="Keep the benchmark workspace for inspection")

    commands.add_parser("clean", help="Remove build/ and dist/ artifacts.")
    return parser


def _package_overview(path: Path):
    """Shared analysis for inspect: package, resolved imports, graph."""
    package = discover(path)
    refs = {
        info.module: extract_imports(parse_file(info.path))
        for info in package.modules if info.report.syntax_valid
    }
    roots = frozenset(
        {info.module.split(".")[0] for info in package.modules} | {package.name}
    )
    known = package.module_names | package.namespace_packages
    is_package = {info.module: info.is_package for info in package.modules}
    resolved = resolve_package_imports(refs, known, roots, is_package)
    graph = build_graph({name: result.internal for name, result in resolved.items()})
    return package, resolved, graph


def _inspect(args: argparse.Namespace) -> int:
    if args.path.suffix == ".mzx" and is_container(args.path):
        return _inspect_mzx(args)
    try:
        package, resolved, graph = _package_overview(args.path)
    except (PackageError, FileNotFoundError, SyntaxError) as exc:
        print(f"pymz: error: {exc}", file=sys.stderr)
        return 2

    if args.json:
        modules = []
        for info in package.modules:
            entry = report_dict(info.report)
            entry["module"] = info.module
            entry["relpath"] = info.relpath
            entry["is_package"] = info.is_package
            result = resolved.get(info.module)
            entry["internal_imports"] = list(result.internal) if result else []
            entry["external_imports"] = [
                {"name": name, "scope": scope}
                for name, scope in (result.external if result else ())
            ]
            entry["import_errors"] = list(result.errors) if result else []
            issues = (
                scan_tree(parse_file(info.path), info.module)
                if info.report.syntax_valid else []
            )
            entry["restricted_unsupported"] = [
                {"line": issue.line, "feature": issue.feature, "message": issue.message}
                for issue in issues
            ]
            modules.append(entry)
        payload = {
            "package": {
                "name": package.name,
                "root": str(package.root),
                "has_root_init": package.has_root_init,
                "module_count": len(package.modules),
                "data_file_count": len(package.data_files),
            },
            "modules": modules,
            "dependencies": {
                name: list(result.internal)
                for name, result in sorted(resolved.items())
            },
            "external": {
                name: scope
                for result in resolved.values()
                for name, scope in result.external
            },
            "build_order": list(graph.order),
            "cycles": [list(cycle) for cycle in graph.cycles],
            "data_files": [
                {"path": data.relpath, "sha256": sha256_file(data.path)}
                for data in package.data_files
            ],
        }
        print(json.dumps(payload, indent=2))
    else:
        print(f"Package: {package.name or '(unnamed)'}")
        for info in package.modules:
            status = "OK" if info.report.syntax_valid else "ERROR"
            print(f"[{status}] {info.relpath}  (module {info.module})")
            if not info.report.syntax_valid:
                print(f"  error: {info.report.error}")
            else:
                result = resolved.get(info.module)
                if result:
                    if result.internal:
                        print("  imports (internal): " + ", ".join(result.internal))
                    if result.external:
                        print(
                            "  imports (external): "
                            + ", ".join(f"{n} ({s})" for n, s in result.external)
                        )
                    for error in result.errors:
                        print(f"  import error: {error}")
                issues = scan_tree(parse_file(info.path), info.module)
                if issues:
                    print("  restricted-mode unsupported:")
                    for issue in issues:
                        print(f"    line {issue.line}: {issue.message}")
        if package.data_files:
            print(f"Data files ({len(package.data_files)}):")
            for data in package.data_files:
                print(f"  {data.relpath}")
        for cycle in graph.cycles:
            print("warning: circular dependency: " + " -> ".join(cycle))
        print(
            f"Analyzed {len(package.modules)} Python file(s), "
            f"{len(package.data_files)} data file(s)."
        )
    return 0 if all(info.report.syntax_valid for info in package.modules) else 2


def _inspect_mzx(args: argparse.Namespace) -> int:
    try:
        container = read_container(args.path)
    except (ValueError, OSError) as exc:
        print(f"pymz: error: {exc}", file=sys.stderr)
        return 2
    if getattr(args, "json", False):
        print(json.dumps({
            "name": container.name,
            "version": container.version,
            "module": container.module,
            "platform": container.platform,
            "abi": container.abi,
            "format": f"MZXL v{container.format_version}",
            "exports": [
                {"name": e.name, "arity": e.arity} for e in container.exports
            ],
            "payload_sha256": container.payload_sha256,
            "payload_bytes": len(container.payload),
        }, indent=2))
        return 0
    print(f"{args.path}: MZX library container {container.name} {container.version}")
    print(f"  format:    MZXL v{container.format_version}, ABI v{container.abi}")
    print(f"  module:    {container.module}")
    print(f"  platform:  {container.platform}")
    print(f"  exports:   {len(container.exports)}")
    for export in container.exports[:20]:
        print(f"    {export.name} ({export.arity} args)")
    if len(container.exports) > 20:
        print(f"    ... and {len(container.exports) - 20} more")
    print(f"  payload:   {len(container.payload)} bytes, sha256 {container.payload_sha256[:16]}...")
    print("  container integrity verified; module code was not executed")
    return 0


#: Build profiles: --mode aliases that select runtime mode + optimization.
PROFILES = {
    "fast": ("native", "1", False),
    "release": ("native", "2", False),
    "debug": ("native", "0", True),
}


def _build(args: argparse.Namespace) -> int:
    target_name = args.target
    if target_name is None:
        host_target = default_host_target()
        if host_target is None:
            print(
                "pymz: error: the build host is not a supported target; "
                "pass --target explicitly (supported: "
                + ", ".join(sorted(TARGETS)) + ").",
                file=sys.stderr,
            )
            return 2
        target_name = host_target.name
    target = get_target(target_name)

    mode = args.mode
    if mode == "portable":
        mode = "restricted"  # runtime-free output; backend pending, fail closed
    debug_info = False
    optimization = args.optimize
    if mode in PROFILES:
        mode, profile_opt, debug_info = PROFILES[mode]
        if optimization is None:
            optimization = profile_opt
    if optimization is None:
        optimization = "3"
    if args.format == "bin":
        print(
            "pymz: error: --format bin (standalone native executable) requires "
            "an embedded CPython runtime bundle or the restricted-subset "
            "compiler; neither is implemented yet. Use --format native "
            "(CPython extension tree) or --format mzx (MZX container, "
            "pending the native module backend).",
            file=sys.stderr,
        )
        return 2

    backend = {
        "native": "Native (Cython C++ -> shared library)",
        "embedded": "Embedded CPython runtime",
        "restricted": "Restricted native (no CPython runtime)",
    }[mode]
    profile_note = f" (profile {args.mode})" if args.mode in PROFILES else ""

    print("Pymz Compiler")
    print("-------------")
    print(f"Source: {args.source}")
    print(f"Target: {target.label} ({target.name})")
    print(f"Backend: {backend}{profile_note}")
    print(f"Optimization: O{optimization}" + (" + debug info" if debug_info else ""))
    print(f"Jobs: {args.jobs}")
    print(f"Cache: {'enabled' if args.use_cache else 'disabled'}")
    print()

    def progress(stage: int, total: int, label: str) -> None:
        print(f"[{stage}/{total}] {label}")

    options = BuildOptions(
        source=args.source,
        target_name=target.name,
        mode=mode,
        fmt=args.format,
        optimization=optimization,
        out_dir=args.out_dir,
        compiler=args.cc,
        target_triple=args.target_triple,
        sysroot=args.sysroot,
        python_include=args.python_include,
        jobs=args.jobs,
        use_cache=args.use_cache,
        debug_info=debug_info,
    )
    try:
        result = build_package(options, progress=progress, log=print)
    except BuildError as exc:
        print(f"pymz: error: {exc}", file=sys.stderr)
        return 2
    except (FileNotFoundError, ValueError) as exc:
        print(f"pymz: error: {exc}", file=sys.stderr)
        return 2

    print()
    print("Build completed.")
    print(
        f"Output: {result.package_dir} "
        f"({result.module_count} module(s), {result.data_file_count} data file(s))"
    )
    print(f"Manifest: {result.manifest_path}")
    if result.cycles:
        print(f"warning: {len(result.cycles)} circular import(s) recorded in the manifest")
    timings = result.timings
    print(
        f"Elapsed: {timings.total:.2f} s "
        f"(analyze {timings.analyze:.2f}, resolve {timings.resolve:.2f}, "
        f"codegen {timings.generate:.2f}, compile {timings.compile:.2f}, "
        f"package {timings.package:.2f}, verify {timings.verify:.2f}; "
        f"jobs {result.jobs})"
    )
    if result.cache_hits or result.cache_misses:
        print(
            f"Cache: {result.cache_hits} hit(s), {result.cache_misses} miss(es)"
        )
    print("Native extension modules require a compatible CPython runtime at load time.")
    return 0


def _convert_options(args: argparse.Namespace) -> ConvertOptions:
    extras_raw = getattr(args, "extras", "") or ""
    extras = tuple(part.strip() for part in extras_raw.split(",") if part.strip())
    from .convert import PYTHON_VERSION

    return ConvertOptions(
        input=args.input,
        target_name=get_target(args.target).name,
        mode=getattr(args, "mode", "hybrid"),
        fmt=getattr(args, "format", "native"),
        version=args.pin_version,
        out_dir=getattr(args, "out_dir", Path("dist")),
        output=args.output if getattr(args, "output", None) else None,
        extras=extras,
        vendor_deps=getattr(args, "vendor_deps", False),
        python_version=getattr(args, "python_version", None) or PYTHON_VERSION,
        compiler=getattr(args, "cc", None),
        python_include=getattr(args, "python_include", None),
        sysroot=getattr(args, "sysroot", None),
        cc_flags=getattr(args, "optimize", "3"),
    )


def _print_report(report: dict) -> None:
    print()
    print("Conversion report")
    print("-----------------")
    print(f"Package:            {report.get('package')}")
    print(f"Version:            {report.get('version')}")
    if report.get("download_bytes") is not None:
        size = int(report["download_bytes"])
        print(f"Download size:      {size / (1024 * 1024):.2f} MiB")
    print(f"Dependencies:       {report.get('dependency_count', 0)}")
    print(f"Native extensions:  {report.get('native_extension_count', 0)}")
    print(f"Mode:               {report.get('mode')}")
    print(f"Target:             {report.get('target')}")
    unsupported = report.get("unsupported") or []
    if unsupported:
        print(f"Unsupported deps:   {len(unsupported)} (see compatibility report)")
    for requirement in report.get("runtime_requirements") or []:
        print(f"Runtime requires:   {requirement}")
    print(f"Elapsed:            {report.get('elapsed_seconds', 0)} s")
    if report.get("output_bytes") is not None:
        print(f"Output size:        {int(report['output_bytes']) / (1024 * 1024):.2f} MiB")
    print(f"Output:             {report.get('output')}")
    print(f"Verification:       {report.get('verification')}")
    print()
    print("Conversion completed.")


def _convert(args: argparse.Namespace) -> int:
    options = _convert_options(args)
    print("Pymz Converter")
    print("--------------")
    print(f"Input:   {options.input}")
    target = get_target(options.target_name)
    print(f"Target:  {target.label} ({target.name})")
    print(f"Mode:    {options.mode}")
    print(f"Format:  {options.fmt}")
    print()
    try:
        report = convert(options, log=print)
    except (ConvertError, PyPIError) as exc:
        print(f"pymz: error: {exc}", file=sys.stderr)
        return 2
    except (BuildError, ValueError, FileNotFoundError) as exc:
        print(f"pymz: error: {exc}", file=sys.stderr)
        return 2
    _print_report(report)
    return 0


def _analyze(args: argparse.Namespace) -> int:
    options = _convert_options(args)
    try:
        result = analyze_input(options, log=print)
    except (ConvertError, PyPIError) as exc:
        print(f"pymz: error: {exc}", file=sys.stderr)
        return 2
    report = result.compatibility_report(options.target_name, "analysis")
    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True))
        return 0
    release = result.release
    print(f"Package:            {release.name if release else result.spec.name}")
    if release:
        print(f"Selected version:   {release.version}")
        print(f"Requires Python:    {release.requires_python or '(any)'}")
        print(f"Summary:            {release.summary}")
    print(f"Target:             {get_target(options.target_name).name}")
    print(f"Dependencies:        {result.resolution.dependency_count()}")
    print(f"Native extensions:  {result.native_extension_count()}")
    print(f"Downloaded size:    {result.total_download_bytes / (1024 * 1024):.2f} MiB")
    print()
    print("Packages:")
    for assessment in result.assessments:
        pkg = result.resolution.packages.get(assessment.canonical)
        version = pkg.version if pkg else "?"
        print(
            f"  {assessment.canonical}=={version}  [{assessment.kind}"
            + (f"/{assessment.language}" if assessment.language else "")
            + f"]  file: {pkg.describe_file() if pkg else '?'}"
        )
        if assessment.external_dependencies:
            print(
                "    external: " + ", ".join(assessment.external_dependencies)
            )
    if result.problems or result.resolution.problems:
        print()
        print("Problems (not skipped silently):")
        for problem in result.resolution.problems + result.problems:
            print(f"  {problem}")
    print()
    print("Runtime-free MZX status: pending (no honest payload path for "
          "CPython-dependent packages yet)")
    return 0


def _verify(args: argparse.Namespace) -> int:
    if args.path.suffix == ".mzx" and is_container(args.path):
        try:
            container = read_container(args.path)
        except (ValueError, OSError) as exc:
            print(f"pymz: error: {exc}", file=sys.stderr)
            return 2
        print(
            f"OK {args.path}: MZXL v{container.format_version} container "
            f"{container.name} {container.version} ({container.platform}), "
            f"ABI v{container.abi}, {len(container.exports)} export(s)"
        )
        print("   payload and container SHA-256 verified; no code executed")
        return 0
    if args.path.suffix == ".mzx":
        print(
            "pymz: error: not an MZXL container (magic mismatch); "
            "MZXL v1 is the only supported MZX container format.",
            file=sys.stderr,
        )
        return 2
    try:
        manifest_path = find_manifest(args.path)
        errors = verify_manifest(manifest_path)
    except ManifestError as exc:
        print(f"pymz: error: {exc}", file=sys.stderr)
        return 2
    if errors:
        print("Verification FAILED:")
        for error in errors:
            print(f"  {error}")
        return 2
    manifest = read_manifest(manifest_path)
    target_name = str(manifest["target"]["name"])
    for entry in manifest["modules"]:
        artifact = manifest_path.parent / str(entry["artifact"])
        info = validate_artifact(artifact, target_name)
        print(f"OK {entry['artifact']} ({info.machine_name}, sha256 verified)")
    for entry in manifest["data_files"]:
        print(f"OK {entry['path']} (sha256 verified)")
    print(
        f"Verified {len(manifest['modules'])} artifact(s), "
        f"{len(manifest['data_files'])} data file(s)."
    )
    return 0


def _info(args: argparse.Namespace) -> int:
    if args.path.suffix == ".mzx" and is_container(args.path):
        return _inspect_mzx(args)
    try:
        manifest = read_manifest(find_manifest(args.path))
    except ManifestError as exc:
        print(f"pymz: error: {exc}", file=sys.stderr)
        return 2
    package = manifest["package"]
    target = manifest["target"]
    print(
        f"Package:  {package['name']} ({package['module_count']} module(s), "
        f"{package['data_file_count']} data file(s))"
    )
    print(f"Mode:     {manifest['mode']}")
    print(f"Target:   {target['name']} ({target['triple']})")
    print(f"Optimization: O{manifest['optimization']}")
    print(f"Pymz:     {manifest['pymz_version']}")
    compiler = manifest.get("compiler") or {}
    if compiler:
        print(
            f"Compiler: {compiler.get('command', '?')} "
            f"({compiler.get('toolchain', '?')}, "
            f"Python ABI {compiler.get('python_abi', '?')})"
        )
    for entry in manifest["modules"]:
        deps = ", ".join(manifest["dependencies"].get(str(entry["module"]), [])) or "-"
        print(f"  {entry['module']}  <-  {deps}")
    external = manifest.get("external") or {}
    if external:
        print(
            "External dependencies: "
            + ", ".join(f"{name} ({scope})" for name, scope in external.items())
        )
    return 0


def _test(args: argparse.Namespace) -> int:
    """Compatibility test: verify containers; import-test build trees."""
    if args.path.suffix == ".mzx":
        try:
            container = read_container(args.path)
        except (ValueError, OSError) as exc:
            print(f"pymz: error: {exc}", file=sys.stderr)
            return 2
        print(f"container OK: {container.name} {container.version} ({container.platform})")
        import platform

        machine = platform.machine().lower()
        machine = {"arm64": "aarch64", "amd64": "x86_64"}.get(machine, machine)
        host = f"{platform.system().lower()}-{machine}"
        if container.platform != host:
            print(
                f"PLATFORM MISMATCH: container is {container.platform}, host is "
                f"{host}; the module would fail to load here (this is an "
                f"expected cross-target check, not a corruption)."
            )
            return 1
        print(f"platform match: {host}")
        print("runtime import test not possible: MZX modules load inside the "
              "Mozhi runtime (mz), which is not embedded in Pymz.")
        return 0
    # Deployment tree: run a real import smoke test in a subprocess.
    manifest_path = find_manifest(args.path)
    manifest = read_manifest(manifest_path)
    package = str(manifest["package"]["name"])
    root = manifest_path.parent
    candidates = [root / package, root, *[p for p in root.rglob(package) if p.is_dir()]]
    base = next((c for c in candidates if c.is_dir()), root)
    code = (
        f"import sys; sys.path.insert(0, {str(base)!r}); "
        f"import {package!r}; print('import OK', {package!r})"
    )
    completed = subprocess.run(
        [sys.executable, "-c", code], capture_output=True, text=True,
        timeout=120, check=False,
    )
    print(completed.stdout.strip())
    if completed.returncode != 0:
        print(completed.stderr.strip()[:2000], file=sys.stderr)
        print("import test FAILED: the deployment tree needs its dependency "
              "packages and a matching CPython at runtime.")
        return 2
    print("Import test passed for the staged tree (root package only).")
    return 0


def _dependencies(args: argparse.Namespace) -> int:
    if args.input.endswith(".mzx"):
        try:
            container = read_container(Path(args.input))
        except (ValueError, OSError) as exc:
            print(f"pymz: error: {exc}", file=sys.stderr)
            return 2
        print(f"{container.name} {container.version}: MZX library module "
              f"{container.module} ({len(container.exports)} exports)")
        print("MZX containers declare exports, not Python dependencies; "
              "dependency metadata lives in the build manifest.")
        return 0
    if Path(args.input).exists() and (Path(args.input) / "dependencies.json").is_file():
        data = json.loads((Path(args.input) / "dependencies.json").read_text())
        for entry in data.get("packages", []):
            required = ", ".join(entry.get("required_by") or []) or "(root)"
            print(f"  {entry['canonical']}=={entry.get('version')}"
                  f"  required by {required}"
                  f"  [{entry.get('file')}]")
        return 0
    options = _convert_options(args)
    try:
        result = analyze_input(options, log=None)
    except (ConvertError, PyPIError) as exc:
        print(f"pymz: error: {exc}", file=sys.stderr)
        return 2
    for entry in result.resolution.manifest()["packages"]:
        required = ", ".join(entry["required_by"]) or "(root)"
        print(f"  {entry['canonical']}=={entry['version']}"
              f"  required by {required}"
              f"  [{entry['file']}]")
    if result.resolution.problems:
        print("problems:")
        for problem in result.resolution.problems:
            print(f"  {problem}")
        return 2
    return 0


def _cache(args: argparse.Namespace) -> int:
    from .cache import BuildCache

    cache = BuildCache(enabled=False)
    if args.cache_command == "stats":
        stats = cache.stats().as_dict()
        print(f"Cache directory: {stats['directory']}")
        print(f"Entries:         {stats['entries']}")
        print(f"Size:            {stats['bytes'] / (1024 * 1024):.2f} MiB")
        print(
            "Hits/misses are per build run; run `pymz build` and check its "
            "summary line for current-build statistics."
        )
        return 0
    if args.cache_command == "clear":
        removed = cache.clear()
        print(f"Removed {removed} cached artifact(s) from {cache.root}.")
        return 0
    return 1


def _benchmark(args: argparse.Namespace) -> int:
    from .benchmark import BenchmarkError, format_report, run_benchmark

    sizes = tuple(
        part.strip() for part in args.sizes.split(",") if part.strip()
    )
    if args.modules is not None and len(sizes) != 1:
        print("pymz: error: --modules requires exactly one --size.",
              file=sys.stderr)
        return 2
    try:
        report = run_benchmark(
            sizes=sizes or ("small",),
            module_override=args.modules,
            compiler=args.cc,
            python_include=args.python_include,
            target_triple=args.target_triple,
            jobs=args.jobs,
        )
    except BenchmarkError as exc:
        print(f"pymz: error: {exc}", file=sys.stderr)
        return 2
    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(format_report(report))
    return 0


def _clean(_: argparse.Namespace) -> int:
    removed = []
    for name in ("build", "dist"):
        directory = Path(name)
        if directory.is_dir():
            shutil.rmtree(directory)
            removed.append(name)
    if removed:
        print("Removed: " + ", ".join(removed))
    else:
        print("Nothing to clean.")
    return 0


def main(argv: list[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    try:
        if args.command == "inspect":
            return _inspect(args)
        if args.command == "build":
            return _build(args)
        if args.command == "convert":
            return _convert(args)
        if args.command == "analyze":
            return _analyze(args)
        if args.command == "verify":
            return _verify(args)
        if args.command == "info":
            return _info(args)
        if args.command == "test":
            return _test(args)
        if args.command == "dependencies":
            return _dependencies(args)
        if args.command == "cache":
            return _cache(args)
        if args.command == "benchmark":
            return _benchmark(args)
        if args.command == "clean":
            return _clean(args)
    except (BuildError, ConvertError, PyPIError, FileNotFoundError, ValueError) as exc:
        print(f"pymz: error: {exc}", file=sys.stderr)
        return 2
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
