import os
import stat
from pathlib import Path

from mzpy.toolchain import (
    lld_available,
    probe_toolchain,
    select_linker,
    toolchain_signature,
)

FAKE_CC = "#!/bin/sh\necho 'FakeCC 9.9.9 (stub)'\n"
FAKE_CYTHON = "#!/bin/sh\necho 'FakeCython 3.9 (stub)'\n"
FAKE_LLD = "#!/bin/sh\nexit 0\n"


def _make_tool(directory: Path, name: str, text: str) -> Path:
    path = directory / name
    path.write_text(text, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR)
    return path


def test_probe_toolchain_ids(monkeypatch, tmp_path: Path) -> None:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    cc = _make_tool(bin_dir, "fakecc", FAKE_CC)
    cython = _make_tool(bin_dir, "cython", FAKE_CYTHON)
    monkeypatch.setenv("MZPY_LINKER", "none")
    info = probe_toolchain(str(cc), str(cython))
    assert info.compiler_id == "FakeCC 9.9.9 (stub)"
    assert info.cython_id == "FakeCython 3.9 (stub)"
    assert info.linker == "default"


def test_lld_detection_via_path(monkeypatch, tmp_path: Path) -> None:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    _make_tool(bin_dir, "ld.lld", FAKE_LLD)
    monkeypatch.delenv("MZPY_LINKER", raising=False)
    monkeypatch.setenv("PATH", str(bin_dir) + os.pathsep + os.environ["PATH"])
    assert lld_available() is True
    assert select_linker(None) == "lld"


def test_lld_disabled_by_env(monkeypatch, tmp_path: Path) -> None:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    _make_tool(bin_dir, "ld.lld", FAKE_LLD)
    monkeypatch.setenv("PATH", str(bin_dir) + os.pathsep + os.environ["PATH"])
    monkeypatch.setenv("MZPY_LINKER", "none")
    assert lld_available() is False
    assert select_linker(None) == "default"


def test_lld_absent_by_default(monkeypatch) -> None:
    monkeypatch.delenv("MZPY_LINKER", raising=False)
    monkeypatch.setattr("shutil.which", lambda _: None)
    assert lld_available() is False
    assert select_linker(None) == "default"


def test_signature_changes_with_toolchain(tmp_path: Path) -> None:
    import pytest

    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    cc = _make_tool(bin_dir, "fakecc", FAKE_CC)
    cc2 = _make_tool(bin_dir, "fakecc2", "#!/bin/sh\necho 'OtherCC 1.0'\n")
    cython = _make_tool(bin_dir, "cython", FAKE_CYTHON)
    with pytest.MonkeyPatch.context() as mp:
        mp.setenv("MZPY_LINKER", "none")
        first = toolchain_signature(probe_toolchain(str(cc), str(cython)))
    with pytest.MonkeyPatch.context() as mp:
        mp.setenv("MZPY_LINKER", "none")
        second = toolchain_signature(probe_toolchain(str(cc2), str(cython)))
    assert first != second


def test_missing_tools_reported_as_none(tmp_path: Path) -> None:
    info = probe_toolchain(str(tmp_path / "nope"), str(tmp_path / "nope2"))
    assert info.compiler_id in {"unknown"} or "No such file" in info.compiler_id
    assert info.cython_id in {"unknown"} or "No such file" in info.cython_id
