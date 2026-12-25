from pathlib import Path

from mzpy.analyzer import analyze_file, analyze_path


def test_analyze_python_file(tmp_path: Path) -> None:
    source = tmp_path / "sample.py"
    source.write_text(
        "import math\nfrom pathlib import Path\n"
        "def add(a, b): return a + b\nclass Box: pass\n",
        encoding="utf-8",
    )
    report = analyze_file(source)
    assert report.syntax_valid
    assert report.imports == ["math", "pathlib"]
    assert "add" in report.functions
    assert "Box" in report.classes


def test_syntax_error_is_reported(tmp_path: Path) -> None:
    source = tmp_path / "broken.py"
    source.write_text("def broken(:\n", encoding="utf-8")
    report = analyze_file(source)
    assert not report.syntax_valid
    assert report.error


def test_analyze_directory(tmp_path: Path) -> None:
    (tmp_path / "a.py").write_text("VALUE = 1\n", encoding="utf-8")
    (tmp_path / "b.txt").write_text("ignored", encoding="utf-8")
    assert len(analyze_path(tmp_path)) == 1
