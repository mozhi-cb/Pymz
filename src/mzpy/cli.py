"""Pymz command-line interface."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from . import __version__
from .analyzer import analyze_path, report_dict
from .backend import BuildError, build_extension


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="mzpy")
    parser.add_argument("--version", action="version", version=f"%(prog)s {__version__}")
    commands = parser.add_subparsers(dest="command", required=True)

    inspect = commands.add_parser("inspect", help="Analyze Python source without executing it.")
    inspect.add_argument("path", type=Path)
    inspect.add_argument("--json", action="store_true")

    build = commands.add_parser("build", help="Build one module as a native extension.")
    build.add_argument("source", type=Path)
    build.add_argument("--target", required=True, choices=["linux-aarch64", "android-arm64"])
    build.add_argument("--out-dir", type=Path, default=Path("dist/native"))
    build.add_argument("--cc")
    build.add_argument("--target-triple")
    build.add_argument("--sysroot", type=Path)
    build.add_argument("--python-include", type=Path)
    build.add_argument("-O", "--optimize", type=int, choices=range(4), default=3)
    return parser


def main(argv: list[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    try:
        if args.command == "inspect":
            reports = [report_dict(item) for item in analyze_path(args.path)]
            if args.json:
                print(json.dumps(reports, indent=2))
            else:
                for item in reports:
                    print(f"[{'OK' if item['syntax_valid'] else 'ERROR'}] {item['path']}")
                    if item["imports"]:
                        print("  imports: " + ", ".join(item["imports"]))
                    if item["error"]:
                        print("  " + str(item["error"]))
                print(f"Analyzed {len(reports)} Python file(s).")
            return 0 if all(item["syntax_valid"] for item in reports) else 2

        if args.command == "build":
            artifact = build_extension(
                args.source, target_name=args.target, out_dir=args.out_dir,
                compiler=args.cc, target_triple=args.target_triple,
                sysroot=args.sysroot, python_include=args.python_include,
                optimization=args.optimize,
            )
            print(f"Native extension: {artifact}")
            print("This is a CPython extension, not a standalone executable or MZX archive.")
            return 0
    except (BuildError, FileNotFoundError, ValueError) as exc:
        print(f"mzpy: error: {exc}", file=sys.stderr)
        return 2
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
