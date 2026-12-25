# Pymz

Pymz is the Python-to-native compiler bridge for the Mozhi ecosystem.

Goal: compile supported Python modules into optimized native extensions for Linux AArch64 and Android ARM64, then distribute verified artifacts through Mozhi MZX packages.

**Status: Phase 1 scaffold.** This initial implementation provides static AST inspection, a Cython-to-C++ single-module build path, target validation, tests, and CI. It does not yet claim arbitrary Python-to-native conversion or a self-contained MZX containing native payloads. MZX embedding must use the actual Mozhi packager/runtime resource API; Pymz will not invent an incompatible archive format.

## Pipeline

Python source -> AST analysis -> Cython C++ generation -> GCC/Clang/Android NDK -> native extension -> Mozhi FFI and MZX adapter.

Cython extensions normally require a compatible CPython runtime. They are not automatically standalone executables and do not remove Python runtime dependencies.

## Requirements

- Python 3.10+
- Cython 3.0+
- GCC or Clang
- Target CPython development headers
- Android NDK for Android cross builds

Install: python -m pip install -e ".[dev]"

Inspect: mzpy inspect ./examples/fastmath

Build on an AArch64 Linux host: mzpy build ./examples/fastmath/core.py --target linux-aarch64 --python-include /usr/include/python3.12 --out-dir ./dist

Android cross builds must provide an Android NDK compiler, target sysroot, and Android-target CPython headers. Host Python headers are never silently reused.

See docs/ARCHITECTURE.md and docs/ROADMAP.md.

## Principles

- Mozhi-first orchestration; Python is bootstrap/build tooling until required Mozhi APIs exist.
- C/C++/Assembly are native backends, not the orchestration language.
- Preserve MZX ABI compatibility and verify checksums before loading.
- Never label a CPython-dependent extension as pure native or standalone.
- Record target, compiler, flags, Python ABI, and source hashes.
