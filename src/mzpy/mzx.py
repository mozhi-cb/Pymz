"""MZXL 1 container reading, writing, and verification.

Implements the MZX library-module container format exactly as confirmed
from the Mozhi sources (``docs/MZX_MODULES.md`` in crossberry-in/mozhi,
byte-verified against the shipped ``mozhi-cb/input`` artifact):

    0    4   magic "MZXL"
    4    2   format version (= 1)
    6    2   module ABI version (= 1)
    8    4   header size (= 160)
    12   24  platform id, NUL-padded ("linux-x86_64", "linux-aarch64", ...)
    36   8   total file size
    44   8   metadata offset (= header size)
    52   4   metadata size (JSON, <= 64 KiB)
    56   8   payload offset (= metadata offset + metadata size)
    64   8   payload size (<= 64 MiB)
    72   32  SHA-256(payload)
    104  32  SHA-256([0,104) ++ [136,total))   container checksum
    136  24  reserved (must be zero)
    160  ..  metadata JSON: {"name","version","module","exports"}
    ..   ..  payload (a platform shared library exporting the MZX ABI)

Metadata JSON: {"name":"...","version":"...","module":"...",
 "exports":[{"name":"...","arity":N},...]}
"""

from __future__ import annotations

import hashlib
import json
import struct
from dataclasses import dataclass
from pathlib import Path

MAGIC = b"MZXL"
FORMAT_VERSION = 1
MODULE_ABI = 1
#: The u16 at offset 6 is the container's ABI stamp: 1 = v1-only module,
#: 2 = ABI-2-capable module (mz_module_desc still reports its own ABI;
#: v2-only runtimes accept 1, v1-only runtimes reject 2 with PKG013).
#: The real mozhi-cb/input artifact ships stamp 2 with a v1 descriptor.
ABI_STAMPS = {1, 2}
HEADER_SIZE = 160
PLATFORM_FIELD = 24
MAX_METADATA = 64 * 1024
MAX_PAYLOAD = 64 * 1024 * 1024
NAME_CHARS = set("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-")

#: Confirmed platform ids: ``{sys}-{machine}`` from the Mozhi
#: ``mzx_platform_id()`` implementation (uname with amd64->x86_64,
#: arm64 normalization; Linux/AArch64 reports aarch64).
PLATFORMS = {
    "linux-aarch64": "linux-aarch64",
    "linux-x86_64": "linux-x86_64",
    "darwin-arm64": "darwin-arm64",
    # Android runs on Linux/aarch64 uname; no distinct MZXL id is
    # confirmed in the wild yet, so Android containers stay unsupported.
}

TARGET_PLATFORMS = {
    "linux-aarch64": "linux-aarch64",
}


class MZXError(ValueError):
    """Raised for malformed, incompatible, or tampered containers."""


@dataclass(frozen=True)
class Export:
    name: str
    arity: int


@dataclass(frozen=True)
class MZXContainer:
    """A verified, decoded MZXL container."""

    path: str
    name: str
    version: str
    module: str
    platform: str
    abi: int
    format_version: int
    exports: tuple[Export, ...]
    metadata: dict
    payload: bytes
    payload_sha256: str


def _sha256(data: bytes) -> bytes:
    return hashlib.sha256(data).digest()


def platform_for(target_name: str) -> str:
    platform = TARGET_PLATFORMS.get(target_name)
    if platform is None:
        raise MZXError(
            f"No confirmed MZXL platform id for target {target_name!r}; "
            f"supported: {', '.join(sorted(TARGET_PLATFORMS))}"
        )
    return platform


def _validate_metadata_shape(name: str, module: str, exports: list) -> None:
    if not name or len(name) > 128 or not set(name) <= NAME_CHARS:
        raise MZXError(f"Invalid container name {name!r} (A-Za-z0-9_-, <= 128).")
    if not module or len(module) > 128:
        raise MZXError(f"Invalid module name {module!r}.")
    if not isinstance(exports, list) or len(exports) > 4096:
        raise MZXError("exports must be a list of at most 4096 entries.")
    for entry in exports:
        if not isinstance(entry, dict):
            raise MZXError("Each export must be an object with name and arity.")
        export_name = entry.get("name")
        arity = entry.get("arity")
        if not isinstance(export_name, str) or not export_name or len(export_name) > 128:
            raise MZXError(f"Invalid export name {export_name!r}.")
        if not isinstance(arity, int) or not (-1 <= arity <= 64):
            raise MZXError(f"Invalid arity for export {export_name!r}: {arity!r}")


def write_container(
    path: Path,
    *,
    name: str,
    version: str,
    module: str,
    platform: str,
    payload: bytes,
    exports: list[dict],
    abi_stamp: int = MODULE_ABI,
) -> Path:
    """Assemble an MZXL v1 container deterministically and write it.

    The container checksum is computed exactly like the Mozhi packager:
    SHA-256 over header[0:104] ++ everything from 136 to EOF, with the
    checksum field itself and the reserved tail excluded.
    """
    _validate_metadata_shape(name, module, exports)
    if abi_stamp not in ABI_STAMPS:
        raise MZXError(f"Invalid ABI stamp {abi_stamp!r} (expected 1 or 2).")
    if not (1 <= len(platform) <= PLATFORM_FIELD - 1):
        raise MZXError(f"Invalid platform id {platform!r}.")
    if len(payload) > MAX_PAYLOAD:
        raise MZXError(f"Payload exceeds the 64 MiB MZXL budget: {len(payload)}")
    if not payload:
        raise MZXError("Refusing to write an empty payload.")

    metadata = {
        "name": name,
        "version": version,
        "module": module,
        "exports": [
            {"name": entry["name"], "arity": entry["arity"]} for entry in exports
        ],
    }
    metadata_bytes = json.dumps(metadata, separators=(",", ":")).encode("utf-8")
    if len(metadata_bytes) > MAX_METADATA:
        raise MZXError(f"Metadata exceeds 64 KiB: {len(metadata_bytes)}")
    payload_offset = HEADER_SIZE + len(metadata_bytes)
    total = payload_offset + len(payload)

    header = bytearray(HEADER_SIZE)
    header[0:4] = MAGIC
    struct.pack_into("<H", header, 4, FORMAT_VERSION)
    struct.pack_into("<H", header, 6, abi_stamp)
    struct.pack_into("<I", header, 8, HEADER_SIZE)
    platform_bytes = platform.encode("ascii")
    header[12:12 + PLATFORM_FIELD] = platform_bytes.ljust(PLATFORM_FIELD, b"\x00")
    struct.pack_into("<Q", header, 36, total)
    struct.pack_into("<Q", header, 44, HEADER_SIZE)
    struct.pack_into("<I", header, 52, len(metadata_bytes))
    struct.pack_into("<Q", header, 56, payload_offset)
    struct.pack_into("<Q", header, 64, len(payload))
    header[72:104] = _sha256(payload)

    blob = bytes(header) + metadata_bytes + payload
    container_checksum = _sha256(blob[0:104] + blob[136:])
    blob = blob[:104] + container_checksum + blob[136:]

    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(blob)
    return path


def read_container(path: Path) -> MZXContainer:
    """Read and fully verify an MZXL container (no code execution)."""
    data = path.read_bytes()
    if len(data) < HEADER_SIZE:
        raise MZXError(f"{path}: truncated container ({len(data)} bytes).")
    if data[:4] != MAGIC:
        raise MZXError(f"{path}: not an MZXL container (magic {data[:4]!r}).")
    format_version, abi = struct.unpack_from("<HH", data, 4)
    if format_version != FORMAT_VERSION:
        raise MZXError(
            f"{path}: unsupported container format version {format_version}."
        )
    if abi not in ABI_STAMPS:
        raise MZXError(
            f"{path}: unsupported module ABI stamp {abi} (expected 1 or 2)."
        )
    header_size = struct.unpack_from("<I", data, 8)[0]
    if header_size != HEADER_SIZE:
        raise MZXError(f"{path}: unexpected header size {header_size}.")
    platform = data[12:12 + PLATFORM_FIELD].split(b"\x00")[0].decode("ascii")
    total = struct.unpack_from("<Q", data, 36)[0]
    meta_offset = struct.unpack_from("<Q", data, 44)[0]
    meta_size = struct.unpack_from("<I", data, 52)[0]
    payload_offset = struct.unpack_from("<Q", data, 56)[0]
    payload_size = struct.unpack_from("<Q", data, 64)[0]

    if total != len(data):
        raise MZXError(f"{path}: size field {total} != file size {len(data)}.")
    if meta_offset != HEADER_SIZE:
        raise MZXError(f"{path}: noncanonical metadata offset {meta_offset}.")
    if payload_offset != HEADER_SIZE + meta_size:
        raise MZXError(f"{path}: noncanonical payload offset {payload_offset}.")
    if payload_size != len(data) - payload_offset:
        raise MZXError(f"{path}: payload size field does not match the file.")
    if meta_size > MAX_METADATA or payload_size > MAX_PAYLOAD:
        raise MZXError(f"{path}: metadata or payload exceeds the MZXL budget.")
    if any(byte != 0 for byte in data[136:160]):
        raise MZXError(f"{path}: reserved header bytes are not zero.")

    stored_payload_hash = data[72:104]
    actual_payload_hash = _sha256(data[payload_offset:])
    if stored_payload_hash != actual_payload_hash:
        raise MZXError(f"{path}: payload SHA-256 mismatch — container tampered.")

    stored_checksum = data[104:136]
    actual_checksum = _sha256(data[0:104] + data[136:])
    if stored_checksum != actual_checksum:
        raise MZXError(f"{path}: container SHA-256 mismatch — container tampered.")

    try:
        metadata = json.loads(data[meta_offset:meta_offset + meta_size].decode("utf-8"))
    except (json.JSONDecodeError, UnicodeDecodeError) as exc:
        raise MZXError(f"{path}: metadata is not valid JSON: {exc}") from exc
    name = metadata.get("name") or ""
    version = metadata.get("version") or ""
    module = metadata.get("module") or ""
    exports_raw = metadata.get("exports") or []
    try:
        _validate_metadata_shape(name, module, exports_raw)
    except MZXError as exc:
        raise MZXError(f"{path}: {exc}") from exc
    if not (1 <= len(platform) <= PLATFORM_FIELD - 1):
        raise MZXError(f"{path}: invalid platform id {platform!r}.")

    return MZXContainer(
        path=str(path),
        name=name,
        version=version,
        module=module,
        platform=platform,
        abi=abi,
        format_version=format_version,
        exports=tuple(
            Export(entry["name"], entry["arity"]) for entry in exports_raw
        ),
        metadata=metadata,
        payload=data[payload_offset:],
        payload_sha256=actual_payload_hash.hex(),
    )


def verify_container(path: Path) -> MZXContainer:
    """Alias for :func:`read_container` with checksum verification built in."""
    return read_container(path)


def is_container(path: Path) -> bool:
    try:
        return path.is_file() and path.read_bytes()[:4] == MAGIC
    except OSError:
        return False
