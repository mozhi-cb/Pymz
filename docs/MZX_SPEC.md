# MZX Specification — confirmed from the Mozhi sources

Pymz's distribution target is the **real** Mozhi MZX ecosystem. This
document records the container format, module ABI, package manifest, and
package-manager CLI as they exist in the Mozhi sources today, so later
Pymz phases integrate against facts instead of guesses. Everything below
was read directly from:

- `crossberry-in/mozhi` (the Mozhi interpreter and package manager):
  `docs/MZX_MODULES.md`, `interpreter/include/mzx_abi.h`,
  `interpreter/src/mz_pkgman.cpp` (the `mz pkg` subcommands).
- `mozhi-cb/input` (a real MZX-only native module release): its
  `sdk/include/mzx_abi.h`, `mozhi.toml`, `scripts/package_release.sh`,
  and the shipped artifact `dist/Input.mzx`, whose bytes were decoded and
  whose checksums were re-verified byte-for-byte while writing this
  document.
- `mozhi-cb/mzpkg` (a demo registry): `Mozhi.toml` manifests and the
  registry format.

Nothing here is invented by Pymz; where a value is still unconfirmed it
is marked **TBD**.

## 1. Two container formats exist

| | MZX 2.0 (`MZX\0`) | MZXL 1 (`MZXL`) |
| --- | --- | --- |
| Purpose | standalone *executable* program | importable *library module* |
| Producer | Rust compiler (`mz build --format mzx`) | `mz pkg build --format mzx` |
| Payload | verified scalar MIR 1.0 | platform shared library (ELF) |
| Execution | `mz run` / native runtime | `dlopen` at `import` time |

Pymz produces **native shared libraries**, so the relevant format is
**MZXL 1**. The two formats never collide (different magic).

## 2. MZXL container format, version 1

Little-endian; all sizes are bytes. (Verified against `Input.mzx`.)

```
0    4   magic "MZXL"
4    2   format version (= 1)
6    2   module ABI version (= 1; real artifacts stamped 2 also exist —
           the loader treats this as the container ABI stamp)
8    4   header size (= 160)
12   24  platform id, NUL-padded ("linux-x86_64", ...)
36   8   total file size
44   8   metadata offset (= header size)
52   4   metadata size (JSON, <= 64 KiB)
56   8   payload offset (= metadata offset + metadata size)
64   8   payload size (<= 64 MiB)
72   32  SHA-256(payload)
104  32  SHA-256([0,104) ++ [136,total))     container checksum
136  24  reserved (must be zero)
160  ..  metadata JSON
..   ..  payload (the shared library)
```

Metadata JSON:

```json
{"name":"mz-http","version":"1.0.0","module":"mz_http",
 "exports":[{"name":"create_server","arity":1},...]}
```

- `name` is the package identity, `[A-Za-z0-9_-]`, <= 128 chars, and must
  equal the manifest `[package] name`.
- `module` is the import-facing name (`[mzx] module`).
- `exports` is the declared table shown by `mz pkg inspect`; the
  authoritative table comes from `mz_module_init()` at load time.
- Platform ids seen in the wild: `linux-x86_64` (23-char printable ASCII
  budget). **TBD**: exact ids for Linux AArch64 (`linux-aarch64` by
  analogy) and Android ARM64 — to be pinned by building real artifacts in
  Phases 4–5.

The loader verifies both checksums, the platform, and the ABI before
anything is written to disk or executed.

## 3. Module ABI, version 1 (`mzx_abi.h`)

A module is a shared library exporting (C linkage):

| Symbol | Required | Purpose |
| --- | --- | --- |
| `mz_module_init` | yes | returns a static `mz_module_desc` (name, version, ABI, export table) |
| `mz_value_free` | yes | frees a value tree the module allocated |
| `mz_module_shutdown` | no | called once at process exit |

Values cross the boundary as `mz_value` cells: `MZ_VALUE_NULL`, `_INT`
(64-bit), `_FLOAT`, `_STRING` (UTF-8, NUL-terminated), `_BOOL`,
`_ARRAY`, `_MAP` (insertion order), `_ERROR`. Functions, classes, and
native handles do **not** cross ABI v1; stateful resources are modeled
as integer handles. ABI v2 adds host callbacks (`mz_module_init2`,
`mz_host_api`) — optional and backward compatible.

Ownership (violation = crash): arguments belong to the runtime; return
values belong to the module until the runtime deep-copies them and calls
`mz_value_free`. Errors are `MZ_VALUE_ERROR` return values.

Export entries are `{name, arity, fn}` where `arity` is the minimum
required argument count (`-1` = any).

## 4. mozhi.toml package manifest

Confirmed keys (from the `input` and `mzpkg` packages):

```toml
[package]
name = "Input"              # must match container metadata name
version = "1.0.0"
description = "..."
license = "MIT"
authors = ["mozhi-cb"]
type = "library"
entry = "dist/Input.mzx"    # .mz source or .mzx container

[release]
enabled = true
format = "mzx"
artifact = "Input.mzx"
install = "binary-only"
exclude_source = true

[build]
language = "c"
sources = ["module/*.c"]
include = ["sdk/include"]

[mzx]
module = "input"            # import-facing name
abi = "1"

[mzx.exports]
read = 0                    # name = arity
choice = 2

[dependencies]
```

Release convention: `dist/<Name>.mzx` plus a `dist/<Name>.mzx.sha256`
sidecar ("<sha256>  <Name>.mzx"), an optional install zip
(`<Name>.mz.pkg.zip` containing only the manifest and the container at
its entry path), `checksums-sha256.txt`, and a `release-manifest.json`
(name, version, module, format `MZXL/1`, abi, platform, exports,
asset hashes).

## 5. Package manager CLI (`mz`)

From `interpreter/src/mz_pkgman.cpp` (Mozhi 3.14+):

- `mz pkg build --format mzx .` — builds the container; never runs code.
- `mz pkg verify <file>.mzx` — container verification, no execution.
- `mz pkg inspect <file>.mzx` — prints format, ABI, name, version,
  platform, exports, integrity status.
- `mz install <pkg>` / registry manager (`mz i rg ...`).

Installation verifies the sidecar checksum, the container checksums,
identity (manifest name == metadata name), and the platform, and fails
closed with `PKG013`-style errors otherwise.

## 6. Pymz integration plan (Phase 5, pending)

Phase 2 keeps `--format mzx` fail-closed. When Phase 5 lands:

1. The native backend gains an MZX target: compiled modules export
   `mz_module_init` / `mz_value_free` and bridge Python values to
   `mz_value` cells (restricted subset; see `features.py`).
2. Pymz emits MZXL v1 containers exactly per §2 with
   `SHA-256(payload)` and the container checksum, plus the `.sha256`
   sidecar and a `mozhi.toml` manifest per §4.
3. `mzpy verify <pkg>.mzx` and `mzpy info <pkg>.mzx` re-verify both
   checksums and decode metadata — compatible with `mz pkg
   verify/inspect` semantics.
4. End-to-end tests run a real Mozhi `mz` CLI when available
   (`mz pkg verify` on Pymz-built containers) and byte-level fixture
   tests otherwise.

Until then, `mzpy build --format mzx` refuses to run rather than
fabricating an unverified container.
