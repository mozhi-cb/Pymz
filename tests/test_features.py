from pathlib import Path

from mzpy.features import scan_module

EXAMPLES = Path(__file__).parent.parent / "examples"


def test_clean_module_has_no_issues() -> None:
    source = "def add(a, b):\n    return a + b\n"
    assert scan_module(source, "mod") == []


def test_eval_detected() -> None:
    issues = scan_module("x = eval('1 + 1')\n", "mod")
    assert len(issues) == 1
    assert issues[0].feature == "dynamic:eval"
    assert issues[0].line == 1


def test_exec_and_compile_detected() -> None:
    source = "exec('x = 1')\ncompile('x', 'f', 'eval')\n"
    issues = scan_module(source, "mod")
    assert {issue.feature for issue in issues} == {"dynamic:exec", "dynamic:compile"}


def test_dynamic_import_detected() -> None:
    issues = scan_module("import importlib\n", "mod")
    assert issues[0].feature == "dynamic:import"


def test_dunder_import_detected() -> None:
    issues = scan_module("m = __import__('os')\n", "mod")
    assert issues[0].feature == "dynamic:__import__"


def test_async_detected() -> None:
    source = "async def f():\n    await g()\n"
    issues = scan_module(source, "mod")
    assert {issue.feature for issue in issues} == {"async"}


def test_generators_detected() -> None:
    issues = scan_module("def g():\n    yield 1\n", "mod")
    assert issues[0].feature == "generators"


def test_metaclass_detected() -> None:
    issues = scan_module("class C(metaclass=type):\n    pass\n", "mod")
    assert issues[0].feature == "metaclass"


def test_multiple_inheritance_detected() -> None:
    issues = scan_module("class C(A, B):\n    pass\n", "mod")
    assert issues[0].feature == "multiple-inheritance"


def test_custom_decorator_detected() -> None:
    source = "def deco(f):\n    return f\n@deco\ndef g():\n    pass\n"
    issues = scan_module(source, "mod")
    assert issues[0].feature == "custom-decorator"


def test_simple_decorators_are_allowed() -> None:
    source = "class C:\n    @staticmethod\n    def s():\n        return 1\n"
    assert scan_module(source, "mod") == []


def test_syntax_error_reported_as_issue() -> None:
    issues = scan_module("def broken(:\n", "mod")
    assert issues[0].feature == "syntax"


def test_example_math_fast_is_restricted_compatible() -> None:
    source = (EXAMPLES / "mypackage" / "math" / "fast.py").read_text(encoding="utf-8")
    assert scan_module(source, "mypackage.math.fast") == []
