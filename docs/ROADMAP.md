# Roadmap

## Phase 1 — Bootstrap scaffold
- [x] AST inspection without importing source.
- [x] Cython C++ translation and one-module native build path.
- [x] Linux AArch64 and Android ARM64 target descriptors.
- [x] Explicit cross-compile requirements and fail-closed validation.
- [x] Unit tests and CI workflow.
- [x] Verify generated ELF machine and dynamic dependencies (Phase 2:
      machine/class/endianness/type; dynamic dependency listing pending).

## Phase 2 — Multi-module package compilation
- [x] Package discovery with dotted module names, nested packages,
      namespace subpackages, and duplicate-name detection.
- [x] Relative and absolute import resolution with fail-closed errors.
- [x] Internal dependency graph, circular-import detection, and a
      deterministic build order.
- [x] Package data file inventory and deployment-tree inclusion.
- [x] External dependency detection (stdlib vs third-party).
- [x] Restricted-mode unsupported Python feature report.
- [x] Reproducible build manifest with SHA-256 source/artifact hashes.
- [x] `mzpy build <package>` staged pipeline, `verify`, `info`, `clean`.
- [x] ELF architecture validation of every produced artifact.
- [x] Tests for all of the above, including a fake-toolchain end-to-end
      build with a real aarch64 ELF payload.
- [x] Real native build + import test in CI on a Linux ARM64 runner.

## Phase 3 — IR and native backend improvements
- [ ] Intermediate representation between analysis and code generation
      (native core `mzxpack` already covers hashing, MZX packing, and
      ELF checking; the IR itself is still pending).
- [ ] Multi-module Cython builds with shared utility modules.
- [ ] C++ source and library integration.
- [ ] NEON optimization hooks for selected hot paths.
- [ ] Constant folding, dead-code elimination, function-level opts.

## Phase 4 — ARM64 and Android NDK cross-compilation
- [ ] Android NDK toolchain detection and target sysroot handling.
- [ ] Android-target CPython headers/runtime guidance and CI job with a
      real NDK build (never reported from an x86 build).
- [ ] Optimized per-target flag sets (O2/O3/Os, LTO where supported).

## Phase 5 — Real MZX packaging and verification
- [ ] MZX native-module backend: `mz_module_init`/`mz_value_free`
      bridge for the restricted subset (per confirmed MZX_ABI v1).
- [ ] MZXL v1 container writer with both SHA-256 checksums, sidecar,
      and mozhi.toml manifest (per confirmed spec in docs/MZX_SPEC.md).
- [ ] `mzpy verify <pkg>.mzx` / `mzpy info <pkg>.mzx`.
- [ ] Interop test with a real `mz pkg verify/inspect` CLI.

## Phase 6 — Mozhi FFI and runtime integration
- [ ] Reusable Mozhi (.mz) packages for build orchestration, hashing,
      target detection, manifest handling, and MZX integration.
- [ ] Mozhi FFI loader and typed function bridge (real runtime API).

## Phase 7 — Performance, caching, and CI
- [x] Incremental compilation and build caching keyed on source hashes,
      compiler version, target configuration, and dependency graph
      (`src/mzpy/cache.py`, `pymz cache stats|clear`).
- [x] Parallel module compilation (`--jobs auto|N`, CPU-capped for
      Android/proot safety, `MZPY_MAX_JOBS` override).
- [x] Native C++20 core for byte-level hot paths with Python fallback
      (`native/mzxpack.cpp`, `src/mzpy/nativecore.py`), cross-validated
      in tests against the Python implementation and the reference MZX
      artifact.
- [x] Toolchain detection and LLD auto-selection with fallback
      (`src/mzpy/toolchain.py`).
- [x] Build profiles (`--mode fast|release|debug|portable`) layered on
      the existing runtime modes without conflicts; per-stage timing
      and cache hit/miss reporting in every build summary.
- [x] `pymz benchmark` with real measured results
      (docs/BENCHMARKS.md); no fabricated numbers, stub-compiler
      environments labeled.
- [ ] Dependency-aware rebuilds; compiler profiling.
- [ ] CI jobs for Linux ARM64 and Android ARM64 where toolchains exist.

## Release
- [ ] Versioned MZX packages per target triple.
- [ ] GitHub Actions release artifacts.
- [ ] mzlib registry metadata and installation docs.
