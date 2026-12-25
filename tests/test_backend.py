"""Phase 1 backend API must keep working unchanged (compat regression test)."""

import os
from pathlib import Path

import pytest
from test_cli import FAKE_CC, FAKE_CYTHON

from mzpy.backend import BuildError, build_extension


@pytest.fixture()
def fake_tools(tmp_path: Path, monkeypatch: pytest.MonkeyPatch):
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    cython = bin_dir / "cython"
    cython.write_text(FAKE_CYTHON, encoding="utf-8")
    cython.chmod(0o755)
    cc = bin_dir / "fakecc"
    cc.write_text(FAKE_CC, encoding="utf-8")
    cc.chmod(0o755)
    include = tmp_path / "python-include"
    include.mkdir()
    (include / "Python.h").write_text("/* fixture */\n", encoding="utf-8")
    monkeypatch.setenv("PATH", str(bin_dir) + os.pathsep + os.environ.get("PATH", ""))
    monkeypatch.setenv(
        "MZPY_TEST_ELF",
        str(Path(__file__).parent / "fixtures" / "elf" / "libaarch64.so"),
    )
    monkeypatch.delenv("MZPY_TEST_LOG", raising=False)
    return {"cc": str(cc), "include": str(include), "tmp": tmp_path}


def test_build_extension_phase1_api(fake_tools, tmp_path: Path) -> None:
    source = tmp_path / "core.py"
    source.write_text("def add(a, b):\n    return a + b\n", encoding="utf-8")
    out_dir = tmp_path / "native"
    artifact = build_extension(
        source,
        target_name="linux-aarch64",
        out_dir=out_dir,
        compiler=fake_tools["cc"],
        python_include=Path(fake_tools["include"]),
        optimization=2,
    )
    assert artifact == out_dir / "core.so"
    assert artifact.is_file()
    from mzpy.elfinfo import read_elf_info

    assert read_elf_info(artifact).machine == 183


def test_build_extension_rejects_missing_source(tmp_path: Path) -> None:
    with pytest.raises(BuildError, match="one existing .py source file"):
        build_extension(
            tmp_path / "nope.py", target_name="linux-aarch64",
            out_dir=tmp_path, compiler="cc",
            python_include=tmp_path,
        )


def test_build_extension_rejects_bad_optimization(tmp_path: Path) -> None:
    source = tmp_path / "core.py"
    source.write_text("x = 1\n", encoding="utf-8")
    with pytest.raises(BuildError, match="Optimization level must be 0..3"):
        build_extension(
            source, target_name="linux-aarch64", out_dir=tmp_path,
            optimization=9,
        )
