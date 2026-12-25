from pathlib import Path

import pytest

from mzpy.packages import PackageError, discover

EXAMPLES = Path(__file__).parent.parent / "examples"


def test_discover_example_package() -> None:
    package = discover(EXAMPLES / "mypackage")
    names = package.module_names
    assert names == {
        "mypackage",
        "mypackage.main",
        "mypackage.math",
        "mypackage.math.fast",
        "mypackage.utils.helper",
    }
    assert package.name == "mypackage"
    assert package.has_root_init
    assert package.modules[0].report.syntax_valid
    assert all(info.report.syntax_valid for info in package.modules)


def test_discover_data_files() -> None:
    package = discover(EXAMPLES / "mypackage")
    relpaths = [data.relpath for data in package.data_files]
    assert "data/constants.json" in relpaths


def test_namespace_subpackage_without_init() -> None:
    package = discover(EXAMPLES / "mypackage")
    assert "mypackage.utils" not in package.module_names
    assert "mypackage.utils" in package.namespace_packages
    # utils itself is importable even though it has no __init__.py
    assert "mypackage.utils.helper" in package.module_names


def test_discover_single_file() -> None:
    package = discover(EXAMPLES / "fastmath" / "core.py")
    assert package.module_names == {"core"}
    assert package.name == "core"
    assert package.data_files == ()
    assert not package.has_root_init


def test_discover_skips_build_artifacts(tmp_path: Path) -> None:
    root = tmp_path / "pkg"
    (root / "__pycache__").mkdir(parents=True)
    (root / "__pycache__" / "junk.py").write_text("x = 1\n", encoding="utf-8")
    (root / "build").mkdir()
    (root / "build" / "gen.py").write_text("x = 2\n", encoding="utf-8")
    (root / ".git").mkdir()
    (root / ".git" / "hook.py").write_text("x = 3\n", encoding="utf-8")
    (root / "real.py").write_text("x = 4\n", encoding="utf-8")
    package = discover(root)
    assert package.module_names == {"pkg.real"}
    assert package.data_files == ()


def test_discover_data_files_skip_hidden(tmp_path: Path) -> None:
    root = tmp_path / "pkg"
    root.mkdir()
    (root / "mod.py").write_text("x = 1\n", encoding="utf-8")
    (root / ".hidden.txt").write_text("no", encoding="utf-8")
    (root / "visible.txt").write_text("yes", encoding="utf-8")
    package = discover(root)
    assert [data.relpath for data in package.data_files] == ["visible.txt"]


def test_duplicate_module_names_fail(tmp_path: Path) -> None:
    root = tmp_path / "pkg"
    root.mkdir()
    (root / "a").mkdir()
    (root / "a.py").write_text("x = 1\n", encoding="utf-8")
    (root / "a" / "__init__.py").write_text("x = 2\n", encoding="utf-8")
    with pytest.raises(PackageError, match="defined by both"):
        discover(root)


def test_non_python_source_rejected(tmp_path: Path) -> None:
    source = tmp_path / "notes.txt"
    source.write_text("hello", encoding="utf-8")
    with pytest.raises(PackageError, match="Not a Python source file"):
        discover(source)


def test_missing_path_raises(tmp_path: Path) -> None:
    with pytest.raises(FileNotFoundError):
        discover(tmp_path / "missing")


def test_empty_directory_raises(tmp_path: Path) -> None:
    root = tmp_path / "empty"
    root.mkdir()
    with pytest.raises(PackageError, match="No Python modules"):
        discover(root)


def test_invalid_package_name_flagged(tmp_path: Path) -> None:
    root = tmp_path / "my-package"
    root.mkdir()
    (root / "mod.py").write_text("x = 1\n", encoding="utf-8")
    package = discover(root)
    assert package.name == ""
    # The root component makes every dotted name unimportable.
    assert [info.module for info in package.invalid_names] == ["my-package.mod"]
