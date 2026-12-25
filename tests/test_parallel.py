"""Parallel compilation and build-cache behavior, measured for real."""

import os
import time
from pathlib import Path

import pytest

from mzpy.builder import BuildOptions, build_package

FIXTURES = Path(__file__).parent / "fixtures"

SLOW_CYTHON = """\
#!/usr/bin/env python3
import sys, time
args = sys.argv[1:]
out = args[args.index("-o") + 1]
open(out, "w").write("// slow fake cython\\n")
time.sleep(0.3)
"""

SLOW_CC = """\
#!/usr/bin/env python3
import os, shutil, sys, time
args = sys.argv[1:]
out = args[args.index("-o") + 1]
shutil.copyfile(os.environ["MZPY_TEST_ELF"], out)
time.sleep(0.3)
"""


def _make_package(root: Path, count: int) -> Path:
    package = root / "parpkg"
    package.mkdir(parents=True)
    (package / "__init__.py").write_text("", encoding="utf-8")
    for index in range(count):
        (package / f"m{index}.py").write_text(
            f"def f{index}(a):\n    return a + {index}\n", encoding="utf-8"
        )
    return package


@pytest.fixture()
def slow_tools(tmp_path: Path, monkeypatch: pytest.MonkeyPatch):
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    for name, body in (("cython", SLOW_CYTHON), ("slowcc", SLOW_CC)):
        tool = bin_dir / name
        tool.write_text(body, encoding="utf-8")
        tool.chmod(0o755)
    include = tmp_path / "include"
    include.mkdir()
    (include / "Python.h").write_text("/* fixture */\n", encoding="utf-8")
    monkeypatch.setenv("PATH", str(bin_dir) + os.pathsep + os.environ.get("PATH", ""))
    monkeypatch.setenv("MZPY_CACHE_DIR", str(tmp_path / "artifacts"))
    monkeypatch.setenv("MZPY_NATIVE_DIR", str(tmp_path / "native"))
    monkeypatch.setenv("MZPY_TEST_ELF", str(FIXTURES / "elf" / "libaarch64.so"))
    monkeypatch.chdir(tmp_path)
    return {"cc": str(bin_dir / "slowcc"), "include": str(include)}


def test_parallel_build_is_faster_than_sequential(slow_tools, tmp_path) -> None:
    package = _make_package(tmp_path, 8)
    common = {
        "source": package,
        "target_name": "linux-aarch64",
        "mode": "native",
        "fmt": "native",
        "out_dir": tmp_path / "out-seq",
        "work_dir": tmp_path / "work-seq",
        "compiler": slow_tools["cc"],
        "python_include": Path(slow_tools["include"]),
        "use_cache": False,
    }

    started = time.perf_counter()
    sequential = build_package(BuildOptions(jobs=1, **common))
    sequential_seconds = time.perf_counter() - started

    parallel_options = {
        **common,
        "out_dir": tmp_path / "out-par",
        "work_dir": tmp_path / "work-par",
    }
    started = time.perf_counter()
    parallel = build_package(BuildOptions(jobs=4, **parallel_options))
    parallel_seconds = time.perf_counter() - started

    assert sequential.module_count == parallel.module_count == 9
    # 18 slow steps x 0.3 s: sequential >= 5.4 s, 4 jobs <= ~1.8 s + overhead.
    assert sequential_seconds > parallel_seconds * 1.5
    assert parallel_seconds < sequential_seconds / 2 + 0.5
    # The artifact set is identical regardless of job count.
    seq_files = sorted(
        str(p.relative_to(sequential.package_dir))
        for p in sequential.package_dir.rglob("*.so")
    )
    par_files = sorted(
        str(p.relative_to(parallel.package_dir))
        for p in parallel.package_dir.rglob("*.so")
    )
    assert seq_files == par_files
    assert parallel.timings.generate < sequential.timings.generate


def test_cached_rebuild_skips_codegen_and_compile(slow_tools, tmp_path) -> None:
    package = _make_package(tmp_path, 3)
    options = {
        "source": package,
        "target_name": "linux-aarch64",
        "mode": "native",
        "fmt": "native",
        "out_dir": tmp_path / "out",
        "work_dir": tmp_path / "work",
        "compiler": slow_tools["cc"],
        "python_include": Path(slow_tools["include"]),
        "use_cache": True,
    }
    first = build_package(BuildOptions(jobs=2, **options))
    assert first.cache_misses >= 4  # 4 modules, all compiled
    assert first.cache_hits == 0

    second = build_package(BuildOptions(jobs=2, **options))
    assert second.cache_hits >= 4
    assert second.cache_misses == 0
    assert second.timings.generate < first.timings.generate
    assert second.timings.compile < first.timings.compile

    # Artifacts are byte-identical across the cached rebuild.
    for so in second.package_dir.rglob("*.so"):
        assert (first.package_dir / so.relative_to(second.package_dir)).read_bytes() \
            == so.read_bytes()


def test_cache_invalidated_by_source_change(slow_tools, tmp_path) -> None:
    package = _make_package(tmp_path, 2)
    options = {
        "source": package,
        "target_name": "linux-aarch64",
        "mode": "native",
        "fmt": "native",
        "out_dir": tmp_path / "out",
        "work_dir": tmp_path / "work",
        "compiler": slow_tools["cc"],
        "python_include": Path(slow_tools["include"]),
        "use_cache": True,
    }
    first = build_package(BuildOptions(jobs=1, **options))
    (package / "m0.py").write_text("def changed(a):\n    return a * 2\n",
                                   encoding="utf-8")
    second = build_package(BuildOptions(jobs=1, **options))
    # Only the changed module is a cache miss; the rest hit.
    assert second.cache_misses == 1
    assert second.cache_hits >= first.cache_misses - 1


def test_cache_invalidated_by_flags_change(slow_tools, tmp_path) -> None:
    package = _make_package(tmp_path, 2)
    options = {
        "source": package,
        "target_name": "linux-aarch64",
        "mode": "native",
        "fmt": "native",
        "out_dir": tmp_path / "out",
        "work_dir": tmp_path / "work",
        "compiler": slow_tools["cc"],
        "python_include": Path(slow_tools["include"]),
        "use_cache": True,
    }
    build_package(BuildOptions(jobs=1, optimization="2", **options))
    changed = build_package(BuildOptions(jobs=1, optimization="3", **options))
    assert changed.cache_misses >= 3  # optimization is part of the key
    assert changed.cache_hits == 0
