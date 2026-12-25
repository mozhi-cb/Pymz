// build.rs — locate or build the C++20 native backend (libpymz_native)
// and link the Rust binary against it.
//
// Resolution order (fail closed with a clear message when nothing works):
//   1. $PYMZ_NATIVE_LIB   — explicit path to a prebuilt shared library
//      (used by the release workflow, which also sets $PYMZ_NATIVE_RPATH).
//   2. <workspace>/build/native/libpymz_native.so — a prior
//      `cmake -S native -B build/native` build.
//   3. Compile native/src/{mzxpack_core,pymz_ffi}.cpp directly with the
//      first available C++20 compiler into OUT_DIR (same fallback the
//      Python implementation's nativecore uses).
//
// Rpath: $PYMZ_NATIVE_RPATH when set (e.g. '$ORIGIN/../lib' for release
// packaging), otherwise the absolute directory of the located library.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn workspace_root() -> PathBuf {
    // cargo sets this to the crate directory: crates/pymz-mzx
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(|parent| parent.parent())
        .map(|root| root.to_path_buf())
        .unwrap_or(manifest)
}

fn candidates() -> Vec<PathBuf> {
    let root = workspace_root();
    let mut names = vec![
        "libpymz_native.so".to_string(),
        "libpymz_native.dylib".to_string(),
    ];
    if cfg!(target_os = "linux") {
        names = vec!["libpymz_native.so".to_string()];
    }
    let mut paths = Vec::new();
    for name in &names {
        paths.push(root.join("build/native").join(name));
        paths.push(root.join("native/build").join(name));
    }
    paths
}

fn find_compiler() -> Option<String> {
    if let Ok(override_compiler) = env::var("MZPY_CXX") {
        if which(&override_compiler) {
            return Some(override_compiler);
        }
    }
    for candidate in ["c++", "g++", "clang++"] {
        if which(candidate) {
            return Some(candidate.to_string());
        }
    }
    None
}

fn which(program: &str) -> bool {
    if program.contains('/') {
        return PathBuf::from(program).is_file();
    }
    let path = env::var("PATH").unwrap_or_default();
    path.split(':').any(|directory| {
        let candidate = PathBuf::from(directory).join(program);
        candidate.is_file()
    })
}

fn main() {
    let root = workspace_root();
    println!("cargo:rerun-if-changed={}", root.join("native/src/mzxpack_core.cpp").display());
    println!("cargo:rerun-if-changed={}", root.join("native/src/pymz_ffi.cpp").display());
    println!("cargo:rerun-if-changed={}", root.join("native/include/pymz_native.h").display());
    println!("cargo:rerun-if-env-changed=PYMZ_NATIVE_LIB");
    println!("cargo:rerun-if-env-changed=PYMZ_NATIVE_RPATH");
    println!("cargo:rerun-if-env-changed=MZPY_CXX");

    let mut library: Option<PathBuf> = None;
    if let Ok(explicit) = env::var("PYMZ_NATIVE_LIB") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            library = Some(path);
        } else {
            panic!(
                "PYMZ_NATIVE_LIB={} does not exist; build the native backend first \
                 (cmake -S native -B build/native && cmake --build build/native)",
                path.display()
            );
        }
    }
    if library.is_none() {
        library = candidates().into_iter().find(|path| path.is_file());
    }
    let library = match library {
        Some(path) => path,
        None => {
            // Fallback: compile the backend with an available C++ compiler.
            let compiler = match find_compiler() {
                Some(name) => name,
                None => panic!(
                    "no C++20 compiler found for the native backend; install g++/clang++ \
                     or run: cmake -S native -B build/native && cmake --build build/native"
                ),
            };
            let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
            let output = out_dir.join("libpymz_native.so");
            let status = Command::new(&compiler)
                .args(["-std=c++20", "-O2", "-fPIC", "-shared"])
                .arg(format!("-I{}", root.join("native/include").display()))
                .arg(root.join("native/src/mzxpack_core.cpp"))
                .arg(root.join("native/src/pymz_ffi.cpp"))
                .arg("-o")
                .arg(&output)
                .status()
                .expect("failed to invoke the C++ compiler");
            if !status.success() {
                panic!("native backend failed to compile with {compiler}");
            }
            output
        }
    };

    let library_dir = library.parent().expect("library directory").to_path_buf();
    println!("cargo:rustc-link-search=native={}", library_dir.display());
    println!("cargo:rustc-link-lib=dylib=pymz_native");
    let rpath = env::var("PYMZ_NATIVE_RPATH").unwrap_or_else(|_| library_dir.display().to_string());
    println!("cargo:rustc-link-arg=-Wl,-rpath,{}", rpath);
}
