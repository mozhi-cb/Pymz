# Rust + C++ Migration Audit

Complete inventory of the existing Pymz implementation before the native
rewrite. Every responsibility listed here must have a destination in the
Rust/C++ architecture or an explicit, documented reason to remain Python
(target-ABI only). This audit was produced by reading every module —
nothing is assumed.

## 1. Implementation inventory (Python)

~5,824 lines across 20 modules in `src/mzpy/`. Line counts and public
surface as of commit `4db3513`.

| Module | Lines | Responsibility | Destination |
|---|---:|---|---|
| `analyzer.py` | 79 | Python AST parse of each module (`ast.parse`), `ModuleReport` (functions, classes, imports, syntax errors) | `pymz-parser` (Rust source scan; AST-lite: token-level import extraction) |
| `packages.py` | 191 | Package discovery: `.py` → dotted module names, `__init__` detection, namespace subpackages, data-file inventory, duplicate-name detection, exclusions (`build/`, `dist/`, `__pycache__/`, VCS, hidden) | `pymz-parser` |
| `imports.py` | 202 | Import resolution: relative-import `__package__` anchoring, absolute resolution against module inventory, symbol vs module edges, fail-closed errors for unresolvable internal imports | `pymz-parser` |
| `graph.py` | 154 | Dependency graph: Tarjan SCC cycle detection, cycle tracing with import chains, deterministic topological order | `pymz-scheduler` |
| `features.py` | ~100 | Restricted-mode unsupported-feature report (metaclasses, async, generators, dynamic eval, …) | `pymz-parser` (Phase 4+, fail-closed parity first) |
| `backend.py` | 175 | Toolchain invocation: `cython -3 --module-name M --cplus -o out src`, `cc -shared -fPIC -O<n> [-g|-DNDEBUG] [--target=T] [--sysroot=S] -Iinc src -o out` + `MZPY_CXXFLAGS`; fail-closed cross/Android checks | `pymz-backend` |
| `builder.py` | 594 | Six-stage pipeline orchestration: options validation, layout checks, parallel codegen/compile (ThreadPoolExecutor), plan-time cache resolution, per-stage timings, deployment tree, manifest assembly, verify | `pymz-core` |
| `manifest.py` | 138 | Deterministic `manifest.json` (`pymz-build-manifest/1`): sorted keys/`indent=2`/trailing newline; sha256 of sources/artifacts; read/verify | `pymz-core` |
| `elfinfo.py` | 149 | ELF header validation (64-bit LE, ET_DYN, machine per target), dynamic `DT_NEEDED` listing | C++ backend (`mzxpack` `elfcheck`) + `pymz-backend` for DT_NEEDED |
| `targets.py` | ~70 | Target registry: `linux-aarch64` (`aarch64-linux-gnu`), `android-arm64` (`aarch64-linux-gnu`? — distinct target requiring NDK), aliases, host matching | `pymz-linker` |
| `mzx.py` | 278 | MZXL v1 container read/write/verify (byte layout + both SHA-256 checksums), metadata shape validation, platform ids | C++ backend (`mzxpack`) via C ABI; `pymz-mzx` wrapper |
| `markers.py` | 328 | PEP 440 versions (rich compare), specifiers incl. `.*` prefix matching, environment markers, default/target environments | `pymz-pypi` |
| `pypi.py` | 320 | PyPI client: input spec parsing (name/URL), canonical names, releases API → `Release`/`ReleaseFile`, downloads + sha256 | `pymz-pypi` (HTTP via `curl` subprocess — see §5) |
| `resolver.py` | 351 | Requirement parsing, marker-active resolution, file pick (pure/target wheels), constraint selection, BFS resolution with problem reporting | `pymz-pypi` |
| `wheels.py` | 367 | Wheel filename tag parsing, platform/python compat, safe member checks, RECORD sha256 verification, METADATA/entry-points parsing, member classification | `pymz-pypi` (zip: own central-directory reader + inflate) |
| `classify.py` | 144 | Package assessment: source/wheel-pure/wheel-target/sdist kinds, language detection, `unsupported_for_mzx` | `pymz-pypi` |
| `sdist.py` | 113 | sdist staging (tar.gz) | `pymz-pypi` (Phase 6) |
| `convert.py` | 508 | Analysis + conversion orchestration: hybrid vendoring with ELF validation, native builds, dependency manifest (`dependencies.json`), fail-closed MZX gate with `*.compatibility.json` | `pymz-core` + `pymz-pypi` |
| `nativecore.py` | 172 | Auto-build of the C++ core (content-stamped), Python fallbacks, `NativeCoreError` | Obsolete after FFI: replaced by direct C-ABI linking in `pymz-mzx` |
| `toolchain.py` | ~90 | Compiler/Cython probing, version ids, LLD detection, signature | `pymz-toolchain` |
| `cache.py` | 173 | Content-addressed cache: key derivation (exact byte format below), get/put/stats/clear, `resolve_jobs` (`auto` = CPUs capped 8, `MZPY_MAX_JOBS`), peak RSS | `pymz-cache` |
| `benchmark.py` | 285 | Synthetic package generation (5/20/50 modules), 5 scenarios, JSON report schema `pymz-benchmark/1`, honest stub labeling | `pymz-cli` benchmark command |
| `cli.py` | 828 | 11 commands (below), profiles, all flags, human output format | `pymz-cli` |

## 2. CLI surface (must remain compatible)

Commands: `inspect`, `build`, `convert`, `analyze`, `verify`, `info`,
`test`, `dependencies`, `cache stats|clear`, `benchmark`, `clean`.

Key flags (full set in `cli.py`): `build --target --mode
native|embedded|restricted|fast|release|debug|portable --format
native|mzx|bin --out-dir --cc --target-triple --sysroot
--python-include -O -j/--jobs --cache/--no-cache`; `convert --mode
native|hybrid|portable --format native|mzx --version -o --out-dir
--extras --vendor-deps --python-version --cc --python-include
--sysroot -O`; `analyze --json`; `benchmark --sizes --modules --cc
--python-include --target-triple --jobs --json`.

Build summary lines that users parse (must be preserved):
`Elapsed: {total:.2f} s (analyze …, resolve …, codegen …, compile …,
package …, verify …; jobs N)` and `Cache: N hit(s), M miss(es)`.

## 3. Six-stage pipeline (exact stage labels)

1. `Analyzing package` — discovery + AST analysis
2. `Resolving dependencies` — import resolution + graph
3. `Generating native code` — Cython per module (parallel, cached)
4. `Compiling target binary` — C++ compile per module (parallel, cached)
5. `Packaging deployment tree` — data files, layout
6. `Verifying output` — manifest checksums + ELF validation

## 4. Byte-level formats that must not drift

- **MZXL container**: magic `MZXL`; u16@4 format=1; u16@6 ABI ∈ {1,2};
  u32@8 header=160; char[24]@12 platform; u64@36 total; u64@44 meta
  offset=160; u32@52 meta size; u64@56 payload offset; u64@64 payload
  size; sha256(payload)@72; sha256(blob[0:104]+blob[136:])@104;
  reserved 136–160 zero; compact JSON metadata. Budgets: meta ≤ 64 KiB,
  payload ≤ 64 MiB. The C++ implementation already reproduces the
  reference `tests/fixtures/mzx/Input.mzx` byte-for-byte.
- **manifest.json**: `json.dumps(manifest, indent=2, sort_keys=True) + "\n"`
  (2-space indent, sorted keys, trailing newline) — the Rust writer must
  produce byte-identical output (differential-tested).
- **Cache key**: SHA-256 over the exact byte sequence
  `b"pymz-artifact/1\n"`, then `module=`, `target=`, `opt=`, `flags=`,
  `linker=`, `pymz=`, `cython=`, `compiler=` lines (each `\n`-terminated),
  then raw `sha256(source_bytes)` digest. Cache layout: `<root>/cc/<key[:2]>/<key>`
  with `<key>.json` sidecar stats.
- **Compiler argv**: `[cc, -shared, -fPIC, -O<n>]` + (`-g` | `-DNDEBUG`)
  + optional `--target=T --sysroot=S` + extra flags + `-I<include>`
  `<generated>` `-o` `<artifact>` + shlex-split `MZPY_CXXFLAGS`; Cython:
  `cython -3 --module-name <module> --cplus -o <out> <src>`.
- **compatibility report**: `pymz-compatibility/1` schema (JSON,
  `sort_keys=True`, indent 2), `mzx_status: "pending"`, blockers list.
- **benchmark report**: `pymz-benchmark/1` schema.

## 5. External tool dependencies (unchanged by the rewrite)

- `cython` binary — required to build Python packages (Python-as-target
  ABI: the spec explicitly allows an optional target compatibility
  dependency; Pymz itself never runs Python).
- C++ compiler: `c++`/`g++`/`clang++`; cross via `zig c++` or NDK clang.
- `ld.lld`/`lld` — optional, auto-detected.
- `curl` — used as the HTTPS client for PyPI metadata/wheel downloads
  (Rust std has no TLS; invoking a controlled `curl` subprocess keeps
  the binary dependency-free of crates.io, which is unreachable from the
  build environment). Failure modes are mapped to explicit errors.
- `cmake`/`ninja` — for building the C++ backend (auto-detected; direct
  `g++` fallback preserved).

## 6. Existing C++20 `mzxpack` (starting point, kept)

`native/mzxpack.cpp` (single translation unit, zero dependencies):
- CLI argv protocol: `pack <payload> <out.mzx> name= version= module=
  platform= [abi=1|2] [export=name:arity]…`, `verify`, `hash`,
  `elfcheck <file> <aarch64|x86-64>`, `version`; exit 0/1/2.
- Self-contained SHA-256; MZXL writer/reader; ET_DYN+machine checks
  (aarch64=183, x86-64=62); budgets enforced.
- Parity already proven: hash == `hashlib`, pack == reference artifact
  byte-for-byte, Python/C++ cross-verified (tests/test_nativecore.py).

## 7. Tests, benchmarks, CI, docs

- 137 Python tests (`pytest`), ruff-clean; suites: CLI end-to-end with
  fake toolchain (real aarch64 ELF fixture), nativecore parity, cache
  key sensitivity/invalidation, toolchain detection, wall-clock parallel
  speedup with slow fakes, mzx roundtrip/tamper, wheels/markers/resolver.
- `benchmarks/report.json` — real measured runs (schema
  `pymz-benchmark/1`), documented in `docs/BENCHMARKS.md`.
- CI: `.github/workflows/ci.yml` (x86-64 unit tests; real AArch64 native
  build + import test on `ubuntu-24.04-arm`), `manim-release.yml` (4
  gates: analyze / hybrid convert / fail-closed MZX / MZXL verify, on
  AArch64).
- Docs: README, ARCHITECTURE, MZX_SPEC, BENCHMARKS, ROADMAP.

## 8. Compatibility requirements (hard rules)

1. CLI commands/flags unchanged (§2), including `--jobs auto`, cache
   flags, profiles, `cache stats|clear`, `benchmark --json`.
2. MZXL container bytes unchanged; `manifest.json` bytes unchanged.
3. Fail-closed behaviors preserved: `--format mzx|bin`, `--mode
   embedded|restricted|portable`, Android-without-NDK, cross-without-cc.
4. Deterministic outputs: same inputs + jobs=1 vs jobs=N → byte-identical
   artifacts and manifest.
5. Honest reporting: no fabricated benchmarks; no claimed support
   without a real test; blockers written to compatibility reports.
6. The Python implementation stays in-tree until the Rust/C++ rewrite
   passes the differential tests (Phase 9 removal is gated on parity).
