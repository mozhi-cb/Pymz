import json
import os
from pathlib import Path

import pytest

from mzpy import cli

EXAMPLES = Path(__file__).parent.parent / "examples"
FIXTURES = Path(__file__).parent / "fixtures"

FAKE_CYTHON = """\
#!/usr/bin/env python3
import os
import sys

args = sys.argv[1:]
module = args[args.index("--module-name") + 1]
out = args[args.index("-o") + 1]
source = args[-1]
with open(out, "w", encoding="utf-8") as handle:
    handle.write(f"// fake cython output for module {module} from {source}\\n")
log = os.environ.get("MZPY_TEST_LOG")
if log:
    with open(log, "a", encoding="utf-8") as handle:
        handle.write("CYTHON " + " ".join(args) + "\\n")
"""

FAKE_CC = """\
#!/usr/bin/env python3
import os
import shutil
import sys

args = sys.argv[1:]
out = args[args.index("-o") + 1]
payload = os.environ["MZPY_TEST_ELF"]
shutil.copyfile(payload, out)
log = os.environ.get("MZPY_TEST_LOG")
if log:
    with open(log, "a", encoding="utf-8") as handle:
        handle.write("CC " + " ".join(args) + "\\n")
"""


@pytest.fixture()
def fake_tools(tmp_path: Path, monkeypatch: pytest.MonkeyPatch):
    """Fake cython + cross cc on PATH; the cc copies a real ELF fixture."""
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
    log = tmp_path / "tool.log"
    monkeypatch.setenv("PATH", str(bin_dir) + os.pathsep + os.environ.get("PATH", ""))
    monkeypatch.setenv("MZPY_TEST_LOG", str(log))
    monkeypatch.setenv("MZPY_TEST_ELF", str(FIXTURES / "elf" / "libaarch64.so"))
    # Isolated content-addressed cache per test: build-cache behavior is
    # part of what these tests exercise.
    monkeypatch.setenv("MZPY_CACHE_DIR", str(tmp_path / "artifact-cache"))
    monkeypatch.setenv("MZPY_NATIVE_DIR", str(tmp_path / "native"))
    monkeypatch.chdir(tmp_path)
    return {"cc": str(cc), "include": str(include), "log": log, "tmp": tmp_path}


def _build(source: Path, tools, *extra: str) -> int:
    return cli.main([
        "build", str(source),
        "--target", "linux-aarch64",
        "--cc", tools["cc"],
        "--python-include", tools["include"],
        *extra,
    ])


def test_inspect_package_json(capsys: pytest.CaptureFixture[str]) -> None:
    code = cli.main(["inspect", str(EXAMPLES / "mypackage"), "--json"])
    assert code == 0
    payload = json.loads(capsys.readouterr().out)
    assert payload["package"]["name"] == "mypackage"
    assert payload["package"]["module_count"] == 5
    assert payload["package"]["data_file_count"] == 1
    modules = {entry["module"]: entry for entry in payload["modules"]}
    assert modules["mypackage.main"]["internal_imports"] == [
        "mypackage.math", "mypackage.math.fast", "mypackage.utils.helper",
    ]
    assert modules["mypackage.main"]["external_imports"] == [
        {"name": "math", "scope": "stdlib"}
    ]
    assert payload["external"] == {"math": "stdlib"}
    assert payload["cycles"] == []


def test_inspect_package_text(capsys: pytest.CaptureFixture[str]) -> None:
    code = cli.main(["inspect", str(EXAMPLES / "mypackage")])
    out = capsys.readouterr().out
    assert code == 0
    assert "[OK] mypackage/main.py  (module mypackage.main)" in out
    assert "imports (internal): mypackage.math, mypackage.math.fast, mypackage.utils.helper" in out
    assert "imports (external): math (stdlib)" in out
    assert "Data files (1):" in out
    assert "Analyzed 5 Python file(s), 1 data file(s)." in out


def test_inspect_circular_package_reports_cycles(
    capsys: pytest.CaptureFixture[str],
) -> None:
    code = cli.main(["inspect", str(EXAMPLES / "circular")])
    out = capsys.readouterr().out
    assert code == 0
    assert "warning: circular dependency:" in out
    assert "circular.a -> circular.b -> circular.c -> circular.a" in out


def test_inspect_syntax_error_exits_2(tmp_path: Path,
                                       capsys: pytest.CaptureFixture[str]) -> None:
    bad = tmp_path / "pkg"
    bad.mkdir()
    (bad / "broken.py").write_text("def broken(:\n", encoding="utf-8")
    assert cli.main(["inspect", str(bad)]) == 2
    assert "[ERROR]" in capsys.readouterr().out


def test_inspect_relative_import_beyond_root(tmp_path: Path,
                                             capsys: pytest.CaptureFixture[str]) -> None:
    pkg = tmp_path / "pkg"
    pkg.mkdir()
    (pkg / "mod.py").write_text("from .. import x\n", encoding="utf-8")
    code = cli.main(["inspect", str(pkg)])
    out = capsys.readouterr().out
    assert code == 0  # inspection reports import problems without failing
    assert "import error:" in out
    assert "beyond" in out


def test_full_package_build_stages_and_artifacts(fake_tools, capsys) -> None:
    code = _build(EXAMPLES / "mypackage", fake_tools, "-O", "2")
    out = capsys.readouterr().out
    assert code == 0, out
    for stage in (
        "[1/6] Analyzing package",
        "[2/6] Resolving dependencies",
        "[3/6] Generating native code",
        "[4/6] Compiling target binary",
        "[5/6] Packaging deployment tree",
        "[6/6] Verifying output",
    ):
        assert stage in out
    assert "Build completed." in out
    assert "warning" not in out  # example package is cycle-free

    dist = Path("dist")
    expected = [
        "mypackage/__init__.so",
        "mypackage/main.so",
        "mypackage/math/__init__.so",
        "mypackage/math/fast.so",
        "mypackage/utils/helper.so",
        "mypackage/data/constants.json",
        "manifest.json",
    ]
    for rel in expected:
        assert (dist / rel).is_file(), rel
    from mzpy.elfinfo import read_elf_info

    info = read_elf_info(dist / "mypackage" / "math" / "fast.so")
    assert info.machine == 183  # real aarch64 ELF payload
    assert (Path("build") / "mypackage" / "math" / "fast.cpp").is_file()

    log = fake_tools["log"].read_text(encoding="utf-8")
    assert "CYTHON -3 --module-name mypackage.math.fast" in log
    assert "CYTHON -3 --module-name mypackage" in log
    cc_lines = [line for line in log.splitlines() if line.startswith("CC ")]
    assert len(cc_lines) == 5
    assert all(" -O2 " in line for line in cc_lines)
    assert all("-fPIC" in line for line in cc_lines)


def test_build_writes_and_verifies_manifest(fake_tools, capsys) -> None:
    assert _build(EXAMPLES / "mypackage", fake_tools) == 0
    capsys.readouterr()
    assert cli.main(["verify", "dist"]) == 0
    assert cli.main(["info", "dist"]) == 0
    info_out = capsys.readouterr().out
    assert "Package:  mypackage" in info_out
    assert "Target:   linux-aarch64 (aarch64-linux-gnu)" in info_out


def test_verify_detects_tampering(fake_tools, capsys) -> None:
    assert _build(EXAMPLES / "mypackage", fake_tools) == 0
    artifact = Path("dist") / "mypackage" / "math" / "fast.so"
    artifact.write_bytes(artifact.read_bytes() + b"tamper")
    assert cli.main(["verify", "dist"]) == 2
    assert "checksum mismatch" in capsys.readouterr().out


def test_build_fails_on_wrong_architecture_payload(fake_tools, monkeypatch, capsys) -> None:
    monkeypatch.setenv("MZPY_TEST_ELF", str(FIXTURES / "elf" / "libx86_64.so"))
    code = _build(EXAMPLES / "mypackage", fake_tools)
    assert code == 2
    err = capsys.readouterr().err
    assert "x86-64" in err
    assert "AArch64" in err
    assert "Build completed." not in capsys.readouterr().out


def test_build_rejects_out_dir_inside_source(fake_tools, capsys) -> None:
    code = _build(EXAMPLES / "mypackage", fake_tools,
                  "--out-dir", str(EXAMPLES / "mypackage" / "dist"))
    assert code == 2
    assert "must not be inside the source" in capsys.readouterr().err


def test_build_single_module_package(fake_tools, capsys) -> None:
    code = _build(EXAMPLES / "fastmath" / "core.py", fake_tools)
    out = capsys.readouterr().out
    assert code == 0, out
    assert (Path("dist") / "core.so").is_file()
    assert (Path("dist") / "manifest.json").is_file()
    assert (Path("build") / "core.cpp").is_file()


def test_build_mzx_format_fails_closed(fake_tools, capsys) -> None:
    code = _build(EXAMPLES / "mypackage", fake_tools, "--format", "mzx")
    assert code == 2
    err = capsys.readouterr().err
    assert "MZX packaging is pending" in err
    assert "docs/MZX_SPEC.md" in err


def test_build_embedded_mode_fails_closed(fake_tools, capsys) -> None:
    code = _build(EXAMPLES / "mypackage", fake_tools, "--mode", "embedded")
    assert code == 2
    assert "not implemented" in capsys.readouterr().err


def test_build_restricted_mode_reports_unsupported(fake_tools, tmp_path, capsys) -> None:
    pkg = tmp_path / "dyn"
    pkg.mkdir()
    (pkg / "mod.py").write_text("x = eval('1')\n", encoding="utf-8")
    code = _build(pkg, fake_tools, "--mode", "restricted")
    assert code == 2
    err = capsys.readouterr().err
    assert "Restricted native mode does not support" in err
    assert "eval" in err


def test_build_restricted_mode_clean_package_still_fails_closed(
    fake_tools, capsys
) -> None:
    code = _build(EXAMPLES / "mypackage" / "math", fake_tools, "--mode", "restricted")
    assert code == 2
    err = capsys.readouterr().err
    assert "restricted native code generator is not implemented" in err


def test_build_requires_target_on_unsupported_host(fake_tools, monkeypatch, capsys) -> None:
    monkeypatch.setattr(cli, "default_host_target", lambda: None)
    code = cli.main(["build", str(EXAMPLES / "mypackage")])
    assert code == 2
    assert "not a supported target" in capsys.readouterr().err


def test_build_target_alias_accepted(fake_tools, capsys) -> None:
    code = cli.main([
        "build", str(EXAMPLES / "fastmath" / "core.py"),
        "--target", "linux-arm64",
        "--cc", fake_tools["cc"],
        "--python-include", fake_tools["include"],
    ])
    assert code == 0, capsys.readouterr().out


def test_verify_mzx_container_roundtrip(tmp_path: Path, capsys) -> None:
    from mzpy.mzx import read_container, write_container

    payload = (FIXTURES / "elf" / "libaarch64.so").read_bytes()
    container = write_container(
        tmp_path / "demo.mzx",
        name="demo", version="1.0.0", module="demo",
        platform="linux-aarch64", payload=payload,
        exports=[{"name": "hello", "arity": 0}],
    )
    assert cli.main(["verify", str(container)]) == 0
    out = capsys.readouterr().out
    assert "MZXL v1 container demo 1.0.0 (linux-aarch64)" in out
    assert "SHA-256 verified" in out
    decoded = read_container(container)
    assert decoded.payload == payload
    assert decoded.exports[0].name == "hello"


def test_verify_mzx_rejects_tampering(tmp_path: Path, capsys) -> None:
    from mzpy.mzx import write_container

    payload = (FIXTURES / "elf" / "libaarch64.so").read_bytes()
    container = write_container(
        tmp_path / "demo.mzx",
        name="demo", version="1.0.0", module="demo",
        platform="linux-aarch64", payload=payload,
        exports=[{"name": "hello", "arity": 0}],
    )
    data = bytearray(container.read_bytes())
    data[-1] ^= 0xFF  # corrupt the payload
    container.write_bytes(data)
    assert cli.main(["verify", str(container)]) == 2
    assert "SHA-256 mismatch" in capsys.readouterr().err


def test_info_mzx_container(tmp_path: Path, capsys) -> None:
    from mzpy.mzx import write_container

    payload = (FIXTURES / "elf" / "libaarch64.so").read_bytes()
    container = write_container(
        tmp_path / "demo.mzx",
        name="demo", version="2.0.0", module="demo",
        platform="linux-aarch64", payload=payload,
        exports=[{"name": "hello", "arity": 0}, {"name": "add", "arity": 2}],
    )
    assert cli.main(["info", str(container)]) == 0
    out = capsys.readouterr().out
    assert "MZX library container demo 2.0.0" in out
    assert "exports:   2" in out
    assert "container integrity verified" in out


def test_verify_mzx_wrong_magic_fails(tmp_path: Path, capsys) -> None:
    fake = tmp_path / "fake.mzx"
    fake.write_bytes(b"NOTM" + b"\x00" * 200)
    assert cli.main(["verify", str(fake)]) == 2
    assert "not an MZXL container" in capsys.readouterr().err


def test_verify_mzx_bad_header_fails(tmp_path: Path, capsys) -> None:
    fake = tmp_path / "fake.mzx"
    fake.write_bytes(b"MZXL" + b"\x00" * 200)
    assert cli.main(["verify", str(fake)]) == 2
    assert "unsupported container format version" in capsys.readouterr().err


def test_clean_removes_artifacts(fake_tools, capsys) -> None:
    assert _build(EXAMPLES / "mypackage", fake_tools) == 0
    capsys.readouterr()
    assert cli.main(["clean"]) == 0
    out = capsys.readouterr().out
    assert "Removed: build, dist" in out
    assert not Path("dist").exists()
    assert not Path("build").exists()
    assert cli.main(["clean"]) == 0
    assert "Nothing to clean." in capsys.readouterr().out


def test_build_unresolvable_import_fails(fake_tools, tmp_path, capsys) -> None:
    pkg = tmp_path / "broken"
    pkg.mkdir()
    (pkg / "__init__.py").write_text("", encoding="utf-8")
    (pkg / "mod.py").write_text("import broken.nonexistent\n", encoding="utf-8")
    code = _build(pkg, fake_tools)
    assert code == 2
    err = capsys.readouterr().err
    assert "Unresolvable imports" in err
    assert "broken.nonexistent" in err
