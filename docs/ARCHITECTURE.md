# Architecture

## Responsibilities

- Mozhi layer (target architecture): orchestration, manifest policy, dependency resolution, ABI checks, native loading, and MZX lifecycle.
- Pymz bootstrap CLI: source inspection, package compilation, and external build-tool invocation until required Mozhi APIs exist.
- Cython: translate supported Python modules to C++ while preserving CPython extension semantics.
- Native toolchain: GCC/Clang for Linux AArch64; Android NDK Clang for Android ARM64.
- MZX adapter: emit the confirmed MZXL container format (see MZX_SPEC.md). Never handcraft a guessed format.

## Pipeline (Phase 2)

1. Discover the package: every `.py` file becomes a module with a dotted
   import name (`mypackage/math/fast.py` -> `mypackage.math.fast`);
   non-Python files become package data; `build/`, `dist/`,
   `__pycache__/`, VCS and hidden directories are excluded.
2. Parse each module with Python AST; never import or execute source.
   Syntax errors and non-importable names fail the build.
3. Resolve imports statically:
   - relative imports follow `__package__` semantics (a package
     `__init__` anchors at itself; a plain module at its parent);
     imports beyond the top-level package are errors;
   - absolute and relative imports resolve against the module
     inventory plus namespace-package prefixes;
   - `from X import n` adds an edge to `X` and to `X.n` when `X.n` is a
     module; symbols are never reported as missing modules;
   - unresolved imports rooted in the package are errors (fail closed);
     everything else is an external dependency classified as stdlib
     (via `sys.stdlib_module_names`) or third-party.
4. Build the dependency graph: edges are module-level "A imports B"
   relations; intrinsic ancestor relations are excluded (Python
   initializes ancestor packages first, so including them would
   fabricate cycles for the normal `__init__`-imports-submodule
   pattern). Cycles are detected (Tarjan SCC) and reported as warnings
   for the extension backend; a deterministic topological order drives
   generation and compilation.
5. Translate every module with Cython using its dotted `--module-name`
   (the `PyInit_*` symbol derives from the final component).
6. Compile each generated C++ file into `<out>/<package>/<path>.so`
   with the target toolchain; copy data files into the tree.
7. Write a deterministic `manifest.json` (sorted keys/lists, no
   timestamps or absolute paths) recording sources, artifacts, data
   files, dependencies, externals, target, mode, compiler, and Python
   ABI tag, all with SHA-256 hashes.
8. Verify: re-check every checksum and parse every produced ELF header
   (64-bit little-endian ET_DYN, machine EM_AARCH64 for both ARM64
   targets). Only then is success reported.

## Import graph semantics

The graph answers "which modules execute because module A is imported".
Own-ancestor imports, package-`__init__` chains, and symbol imports do
not create edges; module-level circular imports (a -> b -> c -> a,
including self-imports) are reported with an import chain. This keeps
cycle detection meaningful: a reported cycle is a genuine module-level
circular import, not an artifact of Python's package initialization
order.

## ABI rules

Linux AArch64 and Android arm64-v8a are distinct targets. Android uses NDK and Android system libraries; a Linux shared object is not an Android shared object. Target CPython headers and runtime must match the target platform. Never use host headers for cross compilation. Cross builds require an explicit `--cc` and target `--python-include`; Android additionally requires `--sysroot`.

## Runtime modes

- `native` (implemented): compiled extension modules loaded by compatible CPython; deployment tree plus manifest.
- `embedded` (pending): extension plus an explicitly packaged compatible Python runtime; fails closed until implemented.
- `restricted` (pending): static Python subset compiled to native code with no CPython runtime, targeting the MZX module ABI (ints, floats, strings, bools, arrays, maps, errors). `features.py` reports the constructs the planned subset rejects (dynamic evaluation, dynamic imports, metaclasses, multiple inheritance, async, generators, custom decorators); `--mode restricted` fails closed with that report instead of generating incorrect output.

Cython output belongs to the native mode unless a verified runtime bundle is provided.

## MZX contract

The container format, module ABI, manifest, and package-manager CLI are
confirmed from the Mozhi sources and recorded in
[docs/MZX_SPEC.md](MZX_SPEC.md). Pymz will emit MZXL v1 containers with
both SHA-256 checksums, declare target OS/architecture/Python ABI, and
verify resources before loading. Until the Phase 5 packager lands,
`--format mzx` fails closed and Pymz emits native deployment trees only.

## Test strategy

Unit tests cover discovery, import resolution (relative/absolute,
errors, externals), the graph (order, cycles, determinism), the
restricted-feature report, manifests (determinism, tampering), and ELF
validation against real aarch64/x86-64 shared objects. The full build
pipeline is tested end to end with a fake toolchain whose compiler step
emits a real aarch64 ELF, so command construction, layout, staging, and
verification are all exercised. Real native compilation runs in CI on a
Linux ARM64 runner (see `.github/workflows/ci.yml`), including an
import test of the built package. Android builds are never claimed
without a real NDK toolchain.
