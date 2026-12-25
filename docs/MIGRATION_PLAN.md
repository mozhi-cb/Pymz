# Migration Plan — Rust Engine + C++20 Native Backend

Execution plan for `docs/RUST_CPP_MIGRATION_AUDIT.md`. Phases follow the
task's ten-phase structure; each phase lands as a small, reviewable
commit with tests and doc updates. **The Python implementation is
removed only in Phase 9, only after differential parity is proven.**

## Constraint that shaped the design

The build environment cannot reach `crates.io`/`static.crates.io`
(verified: HTTP 000) and has no local Rust toolchain. Therefore:

- The Rust workspace uses **only the standard library** — no external
  crates. JSON, SHA-256, zip/inflate, CLI parsing, and thread pooling
  are implemented in-tree (small, tested, std-only).
- Local validation covers the C++ backend (g++ is present); Rust
  compilation and tests run on GitHub Actions runners, which ship Rust
  stable + CMake + Ninja. CI is the compile/test loop for Rust, and the
  differential parity gate runs there.
- HTTPS for PyPI uses a controlled `curl` subprocess (Rust std has no
  TLS; this keeps the binary crate-free). This is an external tool
  dependency like the C++ compiler, not a Python dependency.

## Target layout (additive; existing files untouched)

```
crates/                     Rust workspace (Cargo.toml at root)
  pymz-cli/                 binary crate `pymz`: arg parsing, output format
  pymz-core/                six-stage engine, BuildOptions/Result/Timings, manifest
  pymz-parser/              discovery, import extraction+resolution, features report
  pymz-pypi/                PyPI client, PEP 440 subset, wheels, resolver, classify
  pymz-scheduler/           dependency graph, Tarjan SCC, bounded parallel executor
  pymz-cache/               content-addressed cache, resolve_jobs, RSS
  pymz-toolchain/           compiler/cython/LD probing, signatures
  pymz-backend/             cython + cc subprocess command construction
  pymz-linker/              linker selection, target registry, triples
  pymz-mzx/                 FFI bindings to the C++ backend (C ABI)
  pymz-config/              profiles, env overrides
native/                     C++20 CMake project (existing mzxpack core kept)
  CMakeLists.txt            targets: mzxpack (CLI), pymz_native (shared C ABI)
  mzxpack.cpp               CLI entry (argv protocol unchanged)  [moved logic → core]
  src/mzxpack_core.cpp      core: SHA-256, MZXL pack/verify/read, ELF checks
  src/pymz_ffi.cpp          extern "C" wrappers (stable C ABI)
  include/pymz_native.h     C ABI header
  tests/                    ctest parity tests (reference container, tamper)
```

## C ABI between Rust and C++ (stable, versioned)

```c
#define PYMZ_NATIVE_ABI_VERSION 1

typedef struct {
    int32_t abi_version;        /* must equal PYMZ_NATIVE_ABI_VERSION */
    int32_t verified;           /* 1 when both checksums match */
    uint32_t format_version;
    uint32_t abi_stamp;
    uint64_t payload_size;
    char     platform[32];
    char     payload_sha256[65];
    char     container_sha256[65];
    char     name[128];
    char     version[64];
    char     module[128];
} pymz_mzx_info;

int  pymz_native_abi_version(void);
const char* pymz_native_version(void);
/* All functions return 0 = ok, 1 = verification/format failure,
   2 = IO/system error. On failure, `err` (err_len bytes) receives a
   NUL-terminated human-readable message. */
int pymz_hash_file(const char* path, char out_hex[65], char* err, size_t err_len);
int pymz_hash_bytes(const uint8_t* data, size_t len, char out_hex[65]);
int pymz_verify_file(const char* path, pymz_mzx_info* out, char* err, size_t err_len);
int pymz_pack_file(const char* payload_path, const char* out_path,
                   const char* name, const char* version, const char* module,
                   const char* platform, uint32_t abi_stamp,
                   const char* const* exports, const int32_t* arities,
                   size_t export_count, char* err, size_t err_len);
int pymz_elf_check_file(const char* path, const char* arch /* "aarch64"|"x86-64" */,
                        int* machine_out, char* err, size_t err_len);
```

Rules: no panics across the boundary (all core functions are
`noexcept`-safe with error returns); RAII everywhere; buffers owned by
the caller; fixed-width types; message truncation is safe. Rust side
(`pymz-mzx`) wraps each call in a safe function returning
`Result<T, BackendError>` — the only `unsafe` in the workspace is this
thin, reviewed FFI layer.

## Phase map

- **Phase 1 — Audit** (this commit): inventory + plan + compatibility
  rules; differential test design (byte-identical `manifest.json` and
  artifacts between Python and Rust builds of `examples/mypackage`).
- **Phase 2 — Rust foundation**: workspace, `pymz-cli` skeleton,
  `pymz-config` (profiles/env), error model, `pymz-core` types.
- **Phase 3 — C++ backend**: CMake project; split core/CLI; C ABI;
  ctest parity (reference `Input.mzx` byte-for-byte, tamper detection,
  hash parity); `nativecore.py` updated to build via CMake when present,
  direct `g++` fallback otherwise; Python tests stay green.
- **Phase 4 — Build engine**: parser (discovery/imports/graph),
  scheduler (topological + bounded threads), backend command
  construction (argv parity), cache, toolchain, linker, core pipeline,
  CLI `build`/`verify`/`info`/`clean`/`cache`/`test`. Differential gate:
  Rust `build examples/mypackage` with the same fake toolchain produces
  byte-identical `manifest.json` + artifacts vs Python.
- **Phase 5 — Cache/incremental**: port key derivation byte-exactly;
  atomic writes (temp + rename); per-module invalidation; `--no-cache`.
- **Phase 6 — PyPI engine**: minimal JSON parser (std-only), PEP 440
  version/specifier/marker subset (port of `markers.py` semantics incl.
  `.*` prefix matching), requirement parsing, release selection via
  `curl`, wheel filename classification, zip central-directory reader +
  inflate, RECORD sha256 verification, safe extraction (traversal +
  symlink checks), hybrid staging, `analyze`/`convert`/`dependencies`.
- **Phase 7 — MZX + linking**: `pymz-mzx` FFI wired into `verify`,
  `inspect`, `test`, the fail-closed `--format mzx` gate with
  compatibility reports.
- **Phase 8 — Validation**: differential tests (Python vs Rust) in CI on
  x86-64 and AArch64; real builds with real Cython + zig c++ on the
  AArch64 runner; benchmark workflow comparing implementations on the
  same machine (cold/warm/incremental/parallel/single-job, RSS, hit
  rate) → `docs/BENCHMARKS.md` (real numbers only).
- **Phase 9 — Python removal**: only when the differential suite is
  green on both architectures; `src/mzpy` and pip entry points are
  retired, `pymz` becomes the native binary. The Python test suite runs
  until this phase as the reference implementation.
- **Phase 10 — Release & installer**: release workflow (Linux AArch64 +
  x86_64 binaries + SHA-256 checksums), `install.sh` served via jsDelivr
  (binary download via GitHub Releases API + mandatory checksum
  verification, no sudo), README/CDN docs, migration + benchmark
  reports.

## Risk register (honest)

| Risk | Mitigation |
|---|---|
| No local Rust → slow CI loop | std-only code, conservative style; compile in large batches; keep C++ validated locally |
| Python AST semantics (`ast.parse`) replaced by token-level scan in Rust | differential tests over `examples/` + fixtures; unsupported syntax fails closed, never silently accepted |
| zip/inflate reimplementation | tested against real wheels (`six`, CI); RECORD sha256 catches any extraction error |
| Cython remains a Python tool | allowed by spec (target-ABI dependency); documented; build fails closed with a clear message when `cython` is absent |
| Determinism drift (JSON float/format) | byte-level differential tests on manifests and containers |

## Status

- Phase 1: **complete** (this document + audit).
- Phases 2–10: tracked in `docs/ROADMAP.md` and the PR description;
  each phase's commit records what was actually implemented, tested,
  and measured. No phase is marked complete without its tests passing.
