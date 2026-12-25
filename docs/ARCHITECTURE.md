# Architecture

## Responsibilities

- Mozhi layer (target architecture): orchestration, manifest policy, dependency resolution, ABI checks, native loading, and MZX lifecycle.
- Pymz bootstrap CLI: source inspection and external build-tool invocation until required Mozhi APIs exist.
- Cython: translate supported Python modules to C++ while preserving CPython extension semantics.
- Native toolchain: GCC/Clang for Linux AArch64; Android NDK Clang for Android ARM64.
- MZX adapter: use the supported Mozhi packager API to include native payloads. Never handcraft a guessed MZX format.

## Pipeline

1. Parse source with Python AST; never import or execute it during inspection.
2. Inventory imports and report syntax errors.
3. Translate one selected module with Cython in C++ mode.
4. Compile generated C++ against headers for the selected target CPython ABI.
5. Record compiler, target triple, sysroot, optimization, source hash, and Python ABI.
6. Verify ELF architecture and dynamic dependencies (planned).
7. Pass staged payload to the Mozhi-native MZX adapter (not implemented).

## ABI rules

Linux AArch64 and Android arm64-v8a are distinct targets. Android uses NDK and Android system libraries; a Linux shared object is not an Android shared object. Target CPython headers and runtime must match the target platform. Never use host headers for cross compilation.

## Runtime modes

- native-extension: compiled extension loaded by compatible CPython.
- native-bundled: extension plus an explicitly packaged compatible Python runtime.
- pure-native: future restricted-subset compiler that does not require CPython.

Cython output belongs to native-extension unless a verified runtime bundle is provided.

## MZX contract

Use the actual Mozhi MZX resource/manifest API and current ABI. Declare target OS, architecture, libc/platform, Python ABI, and Mozhi ABI; include SHA-256 checksums; reject incompatible targets; verify resources before loading.

Until the real API and format are confirmed, Pymz emits native artifacts only and does not fabricate .mzx files.
