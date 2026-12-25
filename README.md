# Pymz

Pymz is the Python-to-native compiler bridge for the Mozhi ecosystem.

Goal: compile supported Python packages into optimized native extensions for Linux AArch64 and Android ARM64, then distribute verified artifacts through Mozhi MZX packages.

**Status: Phase 2 complete — multi-module package compilation, with the performance architecture (parallel builds, incremental content-addressed cache, C++20 native core) landed.** Pymz compiles complete Python packages (nested directories, relative and absolute imports, package data) into a verified native deployment tree, one extension module per source module, with a reproducible SHA-256 build manifest. Builds run in parallel (`--jobs`), reuse unchanged modules from a content-addressed cache, and report per-stage timings; a zero-dependency C++20 core (`native/mzxpack.cpp`) handles hashing, MZXL packing, and ELF checking with automatic Python fallback. Measured effects on a 51-module package: 94.9 s sequential → 47.6 s parallel (2 vCPUs) → 0.24 s warm rebuild ([docs/BENCHMARKS.md](docs/BENCHMARKS.md)). MZX packaging remains pending the Phase 5 Mozhi packager integration; the real container/ABI specification has been inspected and is documented in [docs/MZX_SPEC.md](docs/MZX_SPEC.md). Pymz will not invent an incompatible archive format.

## Pipeline (Phase 2)

```
Python package -> discovery -> import resolution -> dependency graph
    -> Cython C++ (per module, dotted names) -> cross/native C++ compile
    -> deployment tree + data files + manifest.json
    -> SHA-256 checksum + ELF architecture verification
```

Cython extensions require a compatible CPython runtime at load time. They are not standalone executables and do not remove Python runtime dependencies.

## Install

- Python 3.10+
- Cython 3.0+ (`python -m pip install Cython`)
- GCC or Clang (native builds) or a cross C++ compiler
- Target CPython development headers (never host headers for cross builds)
- Android NDK for Android cross builds

```
python -m pip install -e ".[dev]"
```

## CLI

```
mzpy inspect examples/mypackage            # analysis: modules, imports, graph,
                                           # cycles, data files, restricted-mode report
mzpy inspect examples/mypackage --json     # machine-readable form

mzpy build examples/mypackage --target linux-arm64   # alias of linux-aarch64
mzpy build examples/mypackage --target android-arm64 --cc <ndk-clang> \
       --python-include <android-python-include> --sysroot <ndk-sysroot>
mzpy build examples/mypackage --mode native       # CPython extensions (default)
mzpy build examples/mypackage --mode embedded     # pending: fails closed today
mzpy build examples/mypackage --mode restricted   # pending: fails closed with a
                                                   # feature report
mzpy build examples/mypackage --format mzx        # pending Phase 5: fails closed
mzpy build examples/mypackage --format bin        # pending: fails closed (needs a
                                                   # runtime bundle)
mzpy build examples/mypackage -O 2                # 0, 1, 2, 3, or s
mzpy build examples/mypackage --mode fast         # profile: O1 + cache (parallel)
mzpy build examples/mypackage --mode release      # profile: O2
mzpy build examples/mypackage --mode debug        # profile: O0 + -g
mzpy build examples/mypackage --jobs 4            # parallel compile (auto = CPUs,
                                                   # capped at 8)
mzpy build examples/mypackage --no-cache          # skip the artifact cache

mzpy verify dist/      # re-verify manifest checksums + ELF architecture
mzpy info dist/        # build metadata: target, modules, dependencies
mzpy clean             # remove build/ and dist/
mzpy cache stats       # content-addressed cache size and entry count
mzpy cache clear       # remove all cached artifacts
mzpy benchmark         # measure sequential/parallel/cached/incremental builds
                       # (see docs/BENCHMARKS.md; real measurements only)
```

Example build output:

```
Pymz Compiler
-------------
Source: examples/mypackage/
Target: Linux ARM64 (linux-aarch64)
Backend: Native (Cython C++ -> shared library)
Optimization: O2
Jobs: auto
Cache: enabled

[1/6] Analyzing package
[2/6] Resolving dependencies
[3/6] Generating native code
[4/6] Compiling target binary
[5/6] Packaging deployment tree
[6/6] Verifying output

Build completed.
Output: dist/mypackage (5 module(s), 1 data file(s))
Manifest: dist/manifest.json
Elapsed: 4.03 s (analyze 0.00, resolve 0.00, codegen 2.21, compile 1.81, package 0.00, verify 0.00; jobs 2)
Cache: 0 hit(s), 5 miss(es)
```

Success is printed only after every stage passes. The verification stage
re-checks every SHA-256 and parses every produced ELF to confirm it is a
64-bit little-endian shared object with the requested machine (EM_AARCH64
for both ARM64 targets).

## Runtime modes

| Mode | Status | Meaning |
| --- | --- | --- |
| `native` | implemented | CPython extension modules (`.so`) per package module; needs a compatible CPython at load time |
| `embedded` | pending | bundle a compatible CPython runtime; fails closed until implemented |
| `restricted` | pending | compile a static Python subset to runtime-free native code; `mzpy inspect` already reports which features the planned subset cannot support, and `--mode restricted` fails closed with that report |

## Layout

```
src/mzpy/
  analyzer.py    AST inspection (Phase 1, preserved)
  packages.py    package discovery, dotted module names, data files
  imports.py     absolute/relative import resolution
  graph.py       dependency graph, cycle detection, build order
  features.py    restricted-mode unsupported-feature report
  backend.py     Cython + C++ toolchain (Phase 1 API preserved)
  builder.py     six-stage package build orchestration (parallel, cached)
  manifest.py    reproducible SHA-256 build manifests
  elfinfo.py     ELF header validation for targets
  targets.py     target descriptors (linux-aarch64, android-arm64)
  nativecore.py  C++20 native core auto-build + fallback (mzxpack)
  toolchain.py   compiler/Cython/LD probing, LLD selection, signatures
  cache.py       content-addressed artifact cache, jobs resolution, RSS
  benchmark.py   measured sequential/parallel/cached/incremental runs
  cli.py         inspect / build / verify / info / clean / cache / benchmark
```

See docs/ARCHITECTURE.md, docs/ROADMAP.md, and docs/MZX_SPEC.md.

## Principles

- Mozhi-first orchestration; Python is bootstrap/build tooling until required Mozhi APIs exist.
- C/C++/Assembly are native backends, not the orchestration language.
- Preserve MZX ABI compatibility and verify checksums before loading.
- Never label a CPython-dependent extension as pure native or standalone.
- Record target, compiler, flags, Python ABI, and source hashes.
- Fail closed: unsupported modes and formats report instead of degrading.
