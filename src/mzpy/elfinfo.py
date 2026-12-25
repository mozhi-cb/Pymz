"""Minimal ELF header inspection for target validation (no execution).

Pymz only inspects ELF files it built or downloaded; it never executes or
loads them. Besides architecture validation, this module reads the
``.dynamic`` section to list ``DT_NEEDED`` shared libraries, which feeds
external-system-dependency detection for downloaded wheels.
"""

from __future__ import annotations

import struct
from dataclasses import dataclass
from pathlib import Path

ELF_MAGIC = b"\x7fELF"
ELFCLASS64 = 2
ELFDATA2LSB = 1
ET_DYN = 3
SHT_DYNAMIC = 6

EM_X86_64 = 62
EM_AARCH64 = 183

ELF_MACHINES = {
    EM_X86_64: "x86-64",
    EM_AARCH64: "AArch64",
    40: "ARM",
    8: "MIPS",
    20: "PowerPC",
    243: "RISC-V",
}

#: Target name -> required e_machine value.
TARGET_MACHINES = {
    "linux-aarch64": EM_AARCH64,
    "android-arm64": EM_AARCH64,
}


class ELFError(ValueError):
    """Raised when an artifact is not a valid ELF for the target."""


@dataclass(frozen=True)
class ELFInfo:
    """Parsed fields of the 64-byte ELF identification header."""

    elf_class: int  # 1 = 32-bit, 2 = 64-bit
    little_endian: bool
    elf_type: int  # 1 = relocatable, 2 = executable, 3 = shared object
    machine: int  # e_machine code
    machine_name: str


def read_elf_info(path: Path) -> ELFInfo:
    """Read and parse the ELF header of *path*."""
    return read_elf_info_from_bytes(path.read_bytes(), str(path))


def read_elf_info_from_bytes(payload: bytes, origin: str = "<bytes>") -> ELFInfo:
    """Parse the ELF identification header from an in-memory image."""
    header = payload[:64]
    if len(header) < 52 or header[:4] != ELF_MAGIC:
        raise ELFError(f"{origin}: not an ELF binary (missing \\x7fELF magic)")
    elf_class = header[4]
    endian = header[5]
    if elf_class not in (1, 2):
        raise ELFError(f"{origin}: invalid ELF class {elf_class}")
    if endian not in (1, 2):
        raise ELFError(f"{origin}: invalid ELF data encoding {endian}")
    if elf_class != ELFCLASS64:
        raise ELFError(f"{origin}: expected a 64-bit ELF, found 32-bit")
    little_endian = endian == ELFDATA2LSB
    fmt = "<" if little_endian else ">"
    elf_type, machine = struct.unpack_from(fmt + "HH", payload, 16)
    return ELFInfo(
        elf_class=elf_class,
        little_endian=little_endian,
        elf_type=elf_type,
        machine=machine,
        machine_name=ELF_MACHINES.get(machine, f"unknown ({machine})"),
    )


def validate_for_target(path: Path, info: ELFInfo, target_name: str) -> None:
    """Fail closed unless *info* matches the shared-library shape of *target*."""
    expected = TARGET_MACHINES.get(target_name)
    if expected is None:
        raise ELFError(f"{path}: no ELF machine rule for target {target_name!r}")
    if not info.little_endian:
        raise ELFError(f"{path}: expected a little-endian ELF for {target_name}")
    if info.elf_type != ET_DYN:
        raise ELFError(
            f"{path}: expected a shared object (ET_DYN), found e_type {info.elf_type}"
        )
    if info.machine != expected:
        raise ELFError(
            f"{path}: ELF machine is {info.machine_name} ({info.machine}), "
            f"but target {target_name} requires "
            f"{ELF_MACHINES[expected]} ({expected})"
        )


def validate_artifact(path: Path, target_name: str) -> ELFInfo:
    """Convenience: parse and validate *path* for *target* in one call."""
    info = read_elf_info(path)
    validate_for_target(path, info, target_name)
    return info


def needed_libraries(path: Path) -> list[str]:
    """DT_NEEDED library names of an ELF file (64-bit only)."""
    return needed_libraries_from_bytes(path.read_bytes(), str(path))


def needed_libraries_from_bytes(payload: bytes, origin: str = "<bytes>") -> list[str]:
    """DT_NEEDED library names of an in-memory 64-bit ELF image."""
    info = read_elf_info_from_bytes(payload, origin)
    fmt = "<" if info.little_endian else ">"
    section_offset = struct.unpack_from(fmt + "I", payload, 0x28)[0]
    section_size = struct.unpack_from(fmt + "H", payload, 0x3A)[0]
    section_count = struct.unpack_from(fmt + "H", payload, 0x3C)[0]
    sections = [
        struct.unpack_from(fmt + "IIQQQQIIQQ", payload, section_offset + i * section_size)
        for i in range(section_count)
    ]
    dynamic = None
    for fields in sections:
        if fields[1] == SHT_DYNAMIC:
            dynamic = fields
            break
    if dynamic is None:
        return []
    offset, size, link = dynamic[4], dynamic[5], dynamic[6]
    if link >= len(sections):
        raise ELFError(f"{origin}: dynamic section has a bad string-table link")
    strtab_offset = sections[link][4]
    needed: list[str] = []
    for entry in range(0, size, 16):
        tag, value = struct.unpack_from(fmt + "QQ", payload, offset + entry)
        if tag == 0:
            break
        if tag == 1:  # DT_NEEDED
            start = strtab_offset + value
            end = payload.find(b"\x00", start)
            if end < 0:
                raise ELFError(f"{origin}: unterminated DT_NEEDED string")
            needed.append(payload[start:end].decode("utf-8", "replace"))
    return needed
