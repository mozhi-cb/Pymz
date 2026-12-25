"""Unsupported Python feature detection for the restricted native mode.

The restricted native mode (Mode C, planned for a later phase) compiles a
static subset of Python to native code with no CPython runtime, targeting
the MZX module ABI whose v1 surface crosses ints, floats, strings, bools,
arrays, maps and errors only. This scanner reports constructs that cannot
be translated faithfully by such a backend so builds fail closed instead
of silently producing incorrect output.

Phase 2 uses the scanner for reporting only; it makes no claim that the
restricted backend itself exists. The list below is the *initial* report
surface and will be refined together with the restricted backend:
"""

from __future__ import annotations

import ast
from dataclasses import dataclass

#: Builtin calls that depend on runtime introspection or dynamic execution.
DYNAMIC_BUILTINS = frozenset({
    "eval", "exec", "compile", "globals", "locals", "vars",
    "breakpoint", "__import__",
})

#: Imports that defeat static resolution.
DYNAMIC_IMPORT_MODULES = frozenset({"importlib", "pkgutil"})

#: Decorators expressible in the restricted subset.
SIMPLE_DECORATORS = frozenset({"staticmethod", "classmethod", "property"})


@dataclass(frozen=True)
class FeatureIssue:
    """One construct unsupported by the restricted native subset."""

    module: str
    line: int
    feature: str  # machine-readable feature key
    message: str  # human-readable description


def _call_name(node: ast.Call) -> str | None:
    if isinstance(node.func, ast.Name):
        return node.func.id
    return None


def scan_tree(tree: ast.Module, module: str) -> list[FeatureIssue]:
    """Scan one parsed module for restricted-unsupported constructs."""
    issues: list[FeatureIssue] = []

    def report(line: int, feature: str, message: str) -> None:
        issues.append(FeatureIssue(module=module, line=line, feature=feature, message=message))

    for node in ast.walk(tree):
        if isinstance(node, ast.Call):
            name = _call_name(node)
            if name in DYNAMIC_BUILTINS:
                report(node.lineno, f"dynamic:{name}",
                       f"call to {name}() cannot be compiled natively")
        elif isinstance(node, (ast.Import, ast.ImportFrom)):
            root = None
            if isinstance(node, ast.Import):
                root = node.names[0].name.split(".")[0] if node.names else None
            elif node.module:
                root = node.module.split(".")[0]
            if root in DYNAMIC_IMPORT_MODULES:
                report(node.lineno, "dynamic:import",
                       f"import of {root} defeats static import resolution")
        elif isinstance(node, ast.AsyncFunctionDef):
            report(node.lineno, "async", "async functions are not supported")
        elif isinstance(node, (ast.Await, ast.AsyncFor, ast.AsyncWith)):
            report(node.lineno, "async", f"{type(node).__name__} is not supported")
        elif isinstance(node, (ast.Yield, ast.YieldFrom)):
            report(node.lineno, "generators", "generators are not supported")
        elif isinstance(node, ast.ClassDef):
            for keyword in node.keywords:
                if keyword.arg == "metaclass":
                    report(node.lineno, "metaclass", "metaclasses are not supported")
            if len(node.bases) > 1:
                report(node.lineno, "multiple-inheritance",
                       "multiple inheritance is not supported")
            for decorator in node.decorator_list:
                if not (isinstance(decorator, ast.Name)
                        and decorator.id in SIMPLE_DECORATORS):
                    report(decorator.lineno, "custom-decorator",
                           "class decorators must be staticmethod/classmethod/property")
        elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            for decorator in node.decorator_list:
                if not (isinstance(decorator, ast.Name)
                        and decorator.id in SIMPLE_DECORATORS):
                    report(decorator.lineno, "custom-decorator",
                           "decorators must be staticmethod, classmethod or property")

    issues.sort(key=lambda issue: (issue.line, issue.feature))
    return issues


def scan_module(source: str, module: str) -> list[FeatureIssue]:
    """Parse *source* and scan it; syntax errors yield a single issue."""
    try:
        tree = ast.parse(source)
    except SyntaxError as exc:
        return [FeatureIssue(module=module, line=exc.lineno or 0, feature="syntax",
                             message=f"syntax error: {exc.msg}")]
    return scan_tree(tree, module)
