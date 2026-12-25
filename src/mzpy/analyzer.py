"""Static Python source inspection; source modules are never imported."""

from __future__ import annotations

import ast
from dataclasses import asdict, dataclass
from pathlib import Path


@dataclass(frozen=True)
class ModuleReport:
    path: str
    module: str
    imports: list[str]
    functions: list[str]
    classes: list[str]
    syntax_valid: bool
    error: str | None = None


def parse_file(path: Path) -> ast.Module:
    """Parse a source file, raising SyntaxError on invalid input.

    Callers that prefer a report instead of an exception should use
    :func:`analyze_file`.
    """
    source = path.read_text(encoding="utf-8")
    return ast.parse(source, filename=str(path))


def analyze_file(path: Path) -> ModuleReport:
    source = path.read_text(encoding="utf-8")
    try:
        tree = ast.parse(source, filename=str(path))
    except SyntaxError as exc:
        return ModuleReport(str(path), path.stem, [], [], [], False,
                            f"{exc.msg} (line {exc.lineno})")

    imports: set[str] = set()
    functions: list[str] = []
    classes: list[str] = []
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            imports.update(alias.name.split(".", 1)[0] for alias in node.names)
        elif isinstance(node, ast.ImportFrom) and node.module:
            imports.add(node.module.split(".", 1)[0])
        elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            functions.append(node.name)
        elif isinstance(node, ast.ClassDef):
            classes.append(node.name)
    return ModuleReport(str(path), path.stem, sorted(imports),
                        sorted(set(functions)), sorted(set(classes)), True)


def analyze_path(path: Path) -> list[ModuleReport]:
    if path.is_file():
        candidates = [path] if path.suffix == ".py" else []
    elif path.is_dir():
        candidates = sorted(
            item for item in path.rglob("*.py")
            if not any(part in {".git", ".venv", "__pycache__", "build", "dist"}
                       for part in item.parts)
        )
    else:
        raise FileNotFoundError(path)
    return [analyze_file(item) for item in candidates]


def report_dict(report: ModuleReport) -> dict[str, object]:
    return asdict(report)
