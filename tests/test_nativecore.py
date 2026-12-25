import hashlib
from pathlib import Path

import pytest

from mzpy import nativecore
from mzpy.mzx import MZXError, read_container, write_container

FIXTURES = Path(__file__).parent / "fixtures"
INPUT_MZX = FIXTURES / "mzx" / "Input.mzx"
AARCH64_ELF = FIXTURES / "elf" / "libaarch64.so"

pytestmark = pytest.mark.skipif(
    nativecore.ensure_mzxpack() is None,
    reason="no C++20 compiler available to build the native core",
)


@pytest.fixture(scope="module")
def binary() -> Path:
    tool = nativecore.ensure_mzxpack()
    assert tool is not None and tool.is_file()
    return tool


def test_native_hash_matches_hashlib(binary: Path, tmp_path: Path) -> None:
    for payload in (b"", b"abc", b"x" * 100_000, AARCH64_ELF.read_bytes()):
        data = tmp_path / "data.bin"
        data.write_bytes(payload)
        assert nativecore.native_hash(data) == hashlib.sha256(payload).hexdigest()


def test_native_verify_real_mozhi_artifact(binary: Path) -> None:
    fields = nativecore.native_verify(INPUT_MZX)
    assert fields is not None
    assert fields["verified"] == "1"
    assert fields["platform"] == "linux-x86_64"
    assert fields["abi"] == "2"
    assert fields["payload_sha256"] == hashlib.sha256(
        INPUT_MZX.read_bytes()[629:]
    ).hexdigest()


def test_native_pack_byte_parity_with_python(binary: Path, tmp_path: Path) -> None:
    original = read_container(INPUT_MZX)
    payload = tmp_path / "payload.bin"
    payload.write_bytes(original.payload)
    out = tmp_path / "native.mzx"
    produced = nativecore.native_pack(
        out, payload=payload, name=original.name, version=original.version,
        module=original.module, platform=original.platform, abi=original.abi,
        exports=[(export.name, export.arity) for export in original.exports],
    )
    assert produced == out
    assert out.read_bytes() == INPUT_MZX.read_bytes()
    # And the Python implementation agrees on the C++-produced container.
    assert read_container(out).payload == original.payload


def test_native_verify_detects_tampering(binary: Path, tmp_path: Path) -> None:
    out = tmp_path / "demo.mzx"
    nativecore.native_pack(
        out, payload=AARCH64_ELF, name="demo", version="1.0.0", module="demo",
        platform="linux-aarch64", exports=[("hi", 0)],
    )
    data = bytearray(out.read_bytes())
    data[-1] ^= 0xFF
    out.write_bytes(data)
    with pytest.raises(nativecore.NativeCoreError):
        nativecore.native_verify(out)


def test_native_elfcheck(binary: Path) -> None:
    assert nativecore.native_elfcheck(AARCH64_ELF, "aarch64") is True
    x86 = FIXTURES / "elf" / "libx86_64.so"
    assert nativecore.native_elfcheck(x86, "aarch64") is False


def test_rebuild_skipped_when_source_unchanged(binary: Path) -> None:
    first = nativecore.ensure_mzxpack()
    stamp = first.parent / "mzxpack.src-sha256"
    stamp_mtime = stamp.stat().st_mtime_ns
    second = nativecore.ensure_mzxpack()
    assert second == first
    assert stamp.stat().st_mtime_ns == stamp_mtime  # no recompile


def test_python_fallback_when_no_compiler(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path,
) -> None:
    monkeypatch.setenv("MZPY_CXX", str(tmp_path / "missing-c++"))
    monkeypatch.setenv("MZPY_NATIVE_DIR", str(tmp_path / "native"))
    assert nativecore.ensure_mzxpack() is None
    assert nativecore.native_hash(AARCH64_ELF) is None
    # The Python implementation still produces the identical container.
    out = tmp_path / "fallback.mzx"
    write_container(
        out, name="demo", version="1.0.0", module="demo",
        platform="linux-aarch64", payload=AARCH64_ELF.read_bytes(),
        exports=[{"name": "hi", "arity": 0}],
    )
    assert read_container(out).exports[0].name == "hi"


def test_mzx_error_for_bad_platform(tmp_path: Path) -> None:
    with pytest.raises(MZXError):
        write_container(
            tmp_path / "bad.mzx", name="demo", version="1.0.0", module="demo",
            platform="not a valid platform id!", payload=b"\x7fELFpayload",
            exports=[],
        )
