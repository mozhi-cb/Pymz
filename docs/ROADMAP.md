# Roadmap

## Phase 1 — Bootstrap scaffold
- [x] AST inspection without importing source.
- [x] Cython C++ translation and one-module native build path.
- [x] Linux AArch64 and Android ARM64 target descriptors.
- [x] Explicit cross-compile requirements and fail-closed validation.
- [x] Unit tests and CI workflow.
- [ ] Verify generated ELF machine and dynamic dependencies.

## Phase 2 — Package analysis
- [ ] Multi-module package graph and relative-import analysis.
- [ ] Dependency metadata and package-data inventory.
- [ ] Unsupported Python feature report.
- [ ] Reproducible build manifest and source hashes.

## Phase 3 — Native backends
- [ ] Multi-module Cython extension builds.
- [ ] C++ source and library integration.
- [ ] Android NDK CI build with target CPython sysroot.
- [ ] Linux AArch64 CI build.
- [ ] NEON and assembly hooks for selected hot paths.

## Phase 4 — Mozhi integration
- [ ] Confirm MZX manifest/resource API from Mozhi source.
- [ ] Implement native resource packager using that API.
- [ ] Implement Mozhi FFI loader and typed function bridge.
- [ ] Verify MZX ABI compatibility and checksums.
- [ ] End-to-end MZX build/inspect/verify/run tests.

## Phase 5 — Runtime and pure-native modes
- [ ] CPython runtime bundle mode with license and security review.
- [ ] Restricted Python subset compiler for runtime-free native output.
- [ ] Benchmarks against CPython and optimized C++ baselines.

## Release
- [ ] Versioned MZX packages per target triple.
- [ ] GitHub Actions release artifacts.
- [ ] mzlib registry metadata and installation docs.
