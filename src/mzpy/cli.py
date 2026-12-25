"""Pymz command-line interface."""

from __future__ import annotations

import argparse
import json
import shutil
import sys
from pathlib import Path

from . import __version__
from .analyzer import parse_file, report_dict
from .backend import BuildError
from .builder import BuildOptions, build_package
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
from .packages import PackageError, discover
from .targets import TARGET_ALIASES, TARGETS, default_host_target, get_target

TARGET_CHOICES = sorted(TARGETS) + sorted(TARGET_ALIASES)


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="mzpy")
    parser.add_argument("--version", action="version", version=f"%(prog)s {__version__}")
    commands = parser.add_subparsers(dest="command", required=True)

    inspect = commands.add_parser(
        "inspect", help="Analyze a Python package or module without executing it."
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
        "--mode", choices=["native", "embedded", "restricted"], default="native",
        help="Runtime mode (default: native CPython extension).",
    )
    build.add_argument(
        "--format", choices=["native", "mzx"], default="native",
        help="Output format (default: native deployment tree).",
    )
    build.add_argument("--out-dir", type=Path, default=Path("dist"))
    build.add_argument("--cc")
    build.add_argument("--target-triple")
    build.add_argument("--sysroot", type=Path)
    build.add_argument("--python-include", type=Path)
    build.add_argument(
        "-O", "--optimize", default="3", choices=["0", "1", "2", "3", "s"],
        help="Native optimization level (default: 3).",
    )

    verify = commands.add_parser("verify", help="Verify a build output or manifest.")
    verify.add_argument("path", type=Path)

    info = commands.add_parser("info", help="Show build or package information.")
    info.add_argument("path", type=Path)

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
    try:
        package, resolved, graph = _package_overview(args.path)
    except (PackageError, FileNotFoundError, SyntaxError) as exc:
        print(f"mzpy: error: {exc}", file=sys.stderr)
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


def _build(args: argparse.Namespace) -> int:
    target_name = args.target
    if target_name is None:
        host_target = default_host_target()
        if host_target is None:
            print(
                "mzpy: error: the build host is not a supported target; "
                "pass --target explicitly (supported: "
                + ", ".join(sorted(TARGETS)) + ").",
                file=sys.stderr,
            )
            return 2
        target_name = host_target.name
    target = get_target(target_name)

    backend = {
        "native": "Native (Cython C++ -> shared library)",
        "embedded": "Embedded CPython runtime",
        "restricted": "Restricted native (no CPython runtime)",
    }[args.mode]

    print("Pymz Compiler")
    print("-------------")
    print(f"Source: {args.source}")
    print(f"Target: {target.label} ({target.name})")
    print(f"Backend: {backend}")
    print(f"Optimization: O{args.optimize}")
    print()

    def progress(stage: int, total: int, label: str) -> None:
        print(f"[{stage}/{total}] {label}")

    options = BuildOptions(
        source=args.source,
        target_name=target.name,
        mode=args.mode,
        fmt=args.format,
        optimization=args.optimize,
        out_dir=args.out_dir,
        compiler=args.cc,
        target_triple=args.target_triple,
        sysroot=args.sysroot,
        python_include=args.python_include,
    )
    try:
        result = build_package(options, progress=progress, log=print)
    except BuildError as exc:
        print(f"mzpy: error: {exc}", file=sys.stderr)
        return 2
    except (FileNotFoundError, ValueError) as exc:
        print(f"mzpy: error: {exc}", file=sys.stderr)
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
    print("Native extension modules require a compatible CPython runtime at load time.")
    return 0


def _verify(args: argparse.Namespace) -> int:
    if args.path.suffix == ".mzx":
        print(
            "mzpy: error: MZX container verification is pending the Phase 5 "
            "Mozhi packager integration; use 'mz pkg verify' from a Mozhi "
            "3.14+ CLI for real MZX containers.",
            file=sys.stderr,
        )
        return 2
    try:
        manifest_path = find_manifest(args.path)
        errors = verify_manifest(manifest_path)
    except ManifestError as exc:
        print(f"mzpy: error: {exc}", file=sys.stderr)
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
    if args.path.suffix == ".mzx":
        print(
            "mzpy: error: MZX container inspection is pending the Phase 5 "
            "Mozhi packager integration; use 'mz pkg inspect' from a Mozhi "
            "3.14+ CLI for real MZX containers.",
            file=sys.stderr,
        )
        return 2
    try:
        manifest = read_manifest(find_manifest(args.path))
    except ManifestError as exc:
        print(f"mzpy: error: {exc}", file=sys.stderr)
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
        if args.command == "verify":
            return _verify(args)
        if args.command == "info":
            return _info(args)
        if args.command == "clean":
            return _clean(args)
    except (BuildError, FileNotFoundError, ValueError) as exc:
        print(f"mzpy: error: {exc}", file=sys.stderr)
        return 2
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
