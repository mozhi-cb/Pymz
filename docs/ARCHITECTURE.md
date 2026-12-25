# Architecture

## Responsibilities

- Mozhi layer (target architecture): orchestration, manifest policy, dependency resolution, ABI checks, native loading, and MZX lifecycle.
- Pymz bootstrap CLI: source inspection, package compilation, and external build-tool invocation until required Mozhi APIs exist.
- Cython: translate supported Python modules to C++ while preserving CPython extension semantics.
- Native core (`native/mzxpack.cpp`): a zero-dependency C++20 tool for the byte-level hot paths — SHA-256 hashing, MZXL container pack/verify, and ELF header checks — with the Python implementation kept as the compatible fallback.
- Native toolchain: GCC/Clang for Linux AArch64; Android NDK Clang for Android ARM64; `zig c++` works as a cross toolchain when GCC/Clang cannot target AArch64.
- MZX adapter: emit the confirmed MZXL container format (see MZX_SPEC.md). Never handcraft a guessed format.

## Pipeline (Phase 2 + performance architecture)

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
5. Plan per-module tasks: each module gets a content-addressed cache
   key (see below). A cache hit is resolved at plan time, exactly once
   per module, and skips both codegen and compile.
6. Translate every module with Cython using its dotted `--module-name`
   (the `PyInit_*` symbol derives from the final component). Translation
   runs on a `ThreadPoolExecutor` when `--jobs > 1`; each task is a
   subprocess, so the GIL is not a bottleneck.
7. Compile each generated C++ file into `<out>/<package>/<path>.so`
   with the target toolchain, also in parallel; compiled artifacts are
   stored in the cache; data files are copied into the tree.
8. Write a deterministic `manifest.json` (sorted keys/lists, no
   timestamps or absolute paths) recording sources, artifacts, data
   files, dependencies, externals, target, mode, compiler, linker,
   toolchain ids, job count, Python ABI tag, and per-module cache
   status, all with SHA-256 hashes.
9. Verify: re-check every checksum and parse every produced ELF header
   (64-bit little-endian ET_DYN, machine EM_AARCH64 for both ARM64
   targets). Only then is success reported.

Compilation order is the deterministic topological order regardless of
job count; parallel runs produce byte-identical artifacts to
sequential runs (asserted by tests).

## Performance architecture

### Parallel builds

`--jobs auto` resolves to `min(cpu_count, 8)`; `MZPY_MAX_JOBS` caps it
further (Android/proot safety). Parallelism is a thread pool around
subprocess calls (Cython and the C++ compiler), so each job is a real
process and the GIL is released while waiting.

### Incremental, content-addressed cache

Cache key = SHA-256 over: module name, source content, target triple,
optimization level, `MZPY_CXXFLAGS`, linker, Cython id, compiler id,
and the Pymz version. Any change to source or configuration invalidates
exactly the affected modules; unchanged modules are copied from the
cache. Cache location: `~/.cache/pymz/cc` (override `MZPY_CACHE_DIR`).
`pymz cache stats` / `pymz cache clear` manage it; `--no-cache`
disables it per build. A warm rebuild skips codegen and compile
entirely (measured: 51-module package rebuilds in ~0.24 s vs 94.9 s
baseline).

### Native core (`mzxpack`)

`src/mzpy/nativecore.py` auto-builds `native/mzxpack.cpp` with the first
available C++20 compiler into `$MZPY_NATIVE_DIR` (default
`~/.cache/pymz/native`), stamped with the source SHA-256 so it rebuilds
only when the source changes. `native_hash`/`native_verify`/
`native_pack`/`native_elfcheck` return `None` when the tool is
unavailable and callers fall back to the pure-Python implementation;
only genuine verification failures raise. The C++ packer reproduces the
reference `Input.mzx` artifact byte-for-byte (tested), and the hash
implementation matches `hashlib.sha256` (tested).

### Toolchain detection

`src/mzpy/toolchain.py` probes the compiler and Cython for identity
strings (fingerprinted into the cache key), selects LLD only when
`ld.lld`/`lld` is on `PATH` or `MZPY_LINKER` forces it, and reports a
toolchain signature for the manifest. When no LLVM toolchain exists
(the common case) the build silently uses the default linker — never a
hard failure.

### Build profiles

`--mode` accepts the runtime modes plus performance profiles:
`fast` (native + O1 + cache), `release` (native + O2), `debug`
(native + O0 + `-g`), and `portable` (alias for the pending restricted
runtime-free mode; fails closed as before). An explicit `-O` still
wins over the profile default.

### Benchmarks

`pymz benchmark` generates synthetic packages (5/20/50 modules), builds
them sequential vs parallel vs cached vs incremental with the real
toolchain, and reports per-stage wall times, cache hit/miss counts,
peak RSS, and artifact size. Results live in
[docs/BENCHMARKS.md](BENCHMARKS.md) and are real measurements only —
stub-compiler environments are labeled as such because their compile
timings are not representative.

## Import graph semantics

The graph answers "which modules execute because module A is imported".
Own-ancestor imports, package-`__init__` chains, and symbol imports do
not create edges; module-level circular imports (a -> b -> c -> a,
including self-imports) are reported with an import chain. This keeps
cycle detection meaningful: a reported cycle is a genuine module-level
circular import, not an artifact of Python's package initialization
order.

## ABI rules

Linux AArch64 and Android arm64-v8a are distinct targets. Android uses NDK and Android system libraries; a Linux shared object is not an Android shared object. Target CPython headers and runtime must match the target platform. Never use host headers for cross compilation. Cross builds require an explicit `--cc` and target `--python-include`; Android additionally requires `--sysroot`. (Exception exercised by benchmarks: the CPython 3.11 headers used for the AArch64 cross build came from a `./configure`d CPython 3.11.9 source tree — same version, and header content is target-independent except `pyconfig.h`, which was generated by a real configure run; ELF outputs validate as AArch64.)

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
verify resources before loading. `native/mzxpack.cpp` implements the
byte layout and both checksums and is cross-validated against the
Python implementation and the reference artifact in tests.

## Test strategy

Unit tests cover discovery, import resolution (relative/absolute,
errors, externals), the graph (order, cycles, determinism), the
restricted-feature report, manifests (determinism, tampering), and ELF
validation against real aarch64/x86-64 shared objects. The full build
pipeline is tested end to end with a fake toolchain whose compiler step
emits a real aarch64 ELF, so command construction, layout, staging, and
verification are all exercised. Parallel and cache behavior are tested
with deliberately slow fake tools (0.3 s per step) so wall-clock
speedup, artifact identity across job counts, cache hits skipping
codegen/compile, and source/flag invalidation are all asserted for
real. The native C++ core is tested for hash parity with hashlib,
byte-for-byte pack parity with the reference MZX artifact, tamper
detection, and ELF machine checking; it skips automatically when no
C++20 compiler exists. Real native compilation runs in CI on a Linux
ARM64 runner (see `.github/workflows/ci.yml`), including an import
test of the built package. Android builds are never claimed without a
real NDK toolchain.
