from pathlib import Path

import pytest

from mzpy.elfinfo import ELFError, read_elf_info, validate_artifact, validate_for_target

FIXTURES = Path(__file__).parent / "fixtures" / "elf"
AARCH64 = FIXTURES / "libaarch64.so"  # real aarch64 shared object (built with zig cc)
X86_64 = FIXTURES / "libx86_64.so"  # real x86-64 shared object


def test_read_real_aarch64_shared_object() -> None:
    info = read_elf_info(AARCH64)
    assert info.machine == 183
    assert info.machine_name == "AArch64"
    assert info.elf_type == 3  # ET_DYN
    assert info.elf_class == 2  # 64-bit
    assert info.little_endian


def test_read_real_x86_64_shared_object() -> None:
    info = read_elf_info(X86_64)
    assert info.machine == 62
    assert info.machine_name == "x86-64"


@pytest.mark.parametrize("target", ["linux-aarch64", "android-arm64"])
def test_validate_aarch64_artifact_for_arm64_targets(target: str) -> None:
    validate_artifact(AARCH64, target)  # must not raise


def test_x86_64_artifact_rejected_for_arm64_target() -> None:
    info = read_elf_info(X86_64)
    with pytest.raises(ELFError, match="x86-64"):
        validate_for_target(X86_64, info, "linux-aarch64")


def test_aarch64_artifact_rejected_for_android_when_type_wrong(tmp_path: Path) -> None:
    # ET_EXEC (e_type=2) instead of ET_DYN must be rejected.
    data = bytearray(AARCH64.read_bytes())
    data[16] = 2
    executable = tmp_path / "exec.so"
    executable.write_bytes(data)
    with pytest.raises(ELFError, match="shared object"):
        validate_artifact(executable, "linux-aarch64")


def test_non_elf_rejected(tmp_path: Path) -> None:
    blob = tmp_path / "blob.so"
    blob.write_bytes(b"MZ not an elf at all, just padding bytes here....")
    with pytest.raises(ELFError, match="not an ELF"):
        read_elf_info(blob)


def test_truncated_elf_rejected(tmp_path: Path) -> None:
    truncated = tmp_path / "short.so"
    truncated.write_bytes(b"\x7fELF\x02\x01\x01")
    with pytest.raises(ELFError):
        read_elf_info(truncated)


def test_big_endian_rejected(tmp_path: Path) -> None:
    data = bytearray(AARCH64.read_bytes())
    data[5] = 2  # ELFDATA2MSB
    big_endian = tmp_path / "be.so"
    big_endian.write_bytes(data)
    with pytest.raises(ELFError, match="little-endian"):
        validate_artifact(big_endian, "linux-aarch64")


def test_unknown_target_has_no_rule() -> None:
    info = read_elf_info(AARCH64)
    with pytest.raises(ELFError, match="no ELF machine rule"):
        validate_for_target(AARCH64, info, "linux-x86-64")
