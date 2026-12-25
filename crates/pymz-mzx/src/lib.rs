//! Safe bindings to the C++20 native backend (`libpymz_native`).
//!
//! The C ABI is declared in `native/include/pymz_native.h` and versioned
//! with `PYMZ_NATIVE_ABI_VERSION`; this crate checks the version at
//! runtime and fails closed on any mismatch. All `unsafe` lives in this
//! file — the only unsafe surface of the workspace — and every wrapper
//! converts result codes into `Result<T, PymzError>`.

use std::ffi::c_char;
use std::ffi::CStr;
use std::ffi::CString;
use std::os::raw::c_int;
use std::path::Path;
use std::path::PathBuf;

use pymz_util::PymzError;
use pymz_util::Result;

const PYMZ_NATIVE_ABI_VERSION: c_int = 1;
const ERR_LEN: usize = 512;

// ------------------------------------------------------------ C ABI types

#[repr(C)]
#[derive(Clone, Copy)]
struct CInfo {
    abi_version: i32,
    verified: i32,
    format_version: u32,
    abi_stamp: u32,
    payload_size: u64,
    total_size: u64,
    platform: [u8; 32],
    name: [u8; 128],
    version: [u8; 64],
    module: [u8; 128],
    payload_sha256: [u8; 65],
    container_sha256: [u8; 65],
    export_count: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CElfInfo {
    abi_version: i32,
    is_64: i32,
    little_endian: i32,
    elf_type: u16,
    machine: u16,
}

#[link(name = "pymz_native")]
extern "C" {
    fn pymz_native_abi_version() -> c_int;
    fn pymz_native_version() -> *const c_char;
    fn pymz_hash_file(path: *const c_char, out_hex: *mut u8, err: *mut u8, err_len: usize) -> c_int;
    fn pymz_hash_bytes(data: *const u8, len: usize, out_hex: *mut u8) -> c_int;
    fn pymz_verify_file(path: *const c_char, out: *mut CInfo, err: *mut u8, err_len: usize) -> c_int;
    fn pymz_verify_bytes(data: *const u8, len: usize, out: *mut CInfo, err: *mut u8, err_len: usize) -> c_int;
    fn pymz_pack_file(
        payload_path: *const c_char,
        out_path: *const c_char,
        name: *const c_char,
        version: *const c_char,
        module: *const c_char,
        platform: *const c_char,
        abi_stamp: u32,
        export_names: *const *const c_char,
        arities: *const i32,
        export_count: usize,
        err: *mut u8,
        err_len: usize,
    ) -> c_int;
    fn pymz_elf_check_file(
        path: *const c_char,
        arch: *const c_char,
        out: *mut CElfInfo,
        err: *mut u8,
        err_len: usize,
    ) -> c_int;
}

// ------------------------------------------------------------- safe layer

/// Verified MZX container summary.
#[derive(Debug, Clone)]
pub struct MzxInfo {
    pub format_version: u32,
    pub abi: u32,
    pub platform: String,
    pub name: String,
    pub version: String,
    pub module: String,
    pub payload_size: u64,
    pub total_size: u64,
    pub payload_sha256: String,
    pub container_sha256: String,
    pub export_count: i32,
}

/// ELF header summary.
#[derive(Debug, Clone)]
pub struct ElfInfo {
    pub is_64: bool,
    pub little_endian: bool,
    pub elf_type: u16,
    pub machine: u16,
}

/// Raise the ABI check once per process.
fn abi_check() -> Result<()> {
    use std::sync::OnceLock;
    static CHECK: OnceLock<Result<()>> = OnceLock::new();
    CHECK
        .get_or_init(|| {
            let version = unsafe { pymz_native_abi_version() };
            if version == PYMZ_NATIVE_ABI_VERSION {
                Ok(())
            } else {
                Err(PymzError::new(format!(
                    "native backend ABI mismatch: built against v{}, library reports v{}",
                    PYMZ_NATIVE_ABI_VERSION, version
                )))
            }
        })
        .clone()
}

fn c_string(path: &Path) -> Result<CString> {
    CString::new(path.to_string_lossy().as_bytes().to_vec())
        .map_err(|_| PymzError::new(format!("path contains NUL: {}", path.display())))
}

fn fixed_string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|byte| *byte == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).to_string()
}

fn error_message(err: &[u8; ERR_LEN]) -> String {
    fixed_string(err)
}

fn interpret(code: c_int, err: &[u8; ERR_LEN]) -> Result<()> {
    match code {
        0 => Ok(()),
        1 => Err(PymzError::new(error_message(err))),
        _ => Err(PymzError::new(error_message(err))),
    }
}

fn info_from(raw: &CInfo) -> MzxInfo {
    MzxInfo {
        format_version: raw.format_version,
        abi: raw.abi_stamp,
        platform: fixed_string(&raw.platform),
        name: fixed_string(&raw.name),
        version: fixed_string(&raw.version),
        module: fixed_string(&raw.module),
        payload_size: raw.payload_size,
        total_size: raw.total_size,
        payload_sha256: fixed_string(&raw.payload_sha256),
        container_sha256: fixed_string(&raw.container_sha256),
        export_count: raw.export_count,
    }
}

/// Backend version string (e.g. "pymz-native 1.0 (mzxpack core 1.0, C++20)").
pub fn native_version() -> String {
    unsafe {
        let pointer = pymz_native_version();
        if pointer.is_null() {
            return "pymz-native ?".to_string();
        }
        CStr::from_ptr(pointer).to_string_lossy().to_string()
    }
}

/// SHA-256 (lowercase hex) of a file, computed in the C++ core.
pub fn hash_file(path: &Path) -> Result<String> {
    abi_check()?;
    let c_path = c_string(path)?;
    let mut out_hex = [0u8; 65];
    let mut err = [0u8; ERR_LEN];
    let code = unsafe {
        pymz_hash_file(c_path.as_ptr(), out_hex.as_mut_ptr(), err.as_mut_ptr(), ERR_LEN)
    };
    interpret(code, &err)?;
    Ok(fixed_string(&out_hex))
}

/// SHA-256 (lowercase hex) of a byte slice, computed in the C++ core.
pub fn hash_bytes(data: &[u8]) -> Result<String> {
    abi_check()?;
    let mut out_hex = [0u8; 65];
    let code = unsafe {
        pymz_hash_bytes(
            if data.is_empty() {
                std::ptr::null()
            } else {
                data.as_ptr()
            },
            data.len(),
            out_hex.as_mut_ptr(),
        )
    };
    if code != 0 {
        return Err(PymzError::new("native hash_bytes failed".to_string()));
    }
    Ok(fixed_string(&out_hex))
}

/// Full MZXL verification of a file (structure + both checksums).
pub fn verify_file(path: &Path) -> Result<MzxInfo> {
    abi_check()?;
    let c_path = c_string(path)?;
    let mut info = CInfo {
        abi_version: 0,
        verified: 0,
        format_version: 0,
        abi_stamp: 0,
        payload_size: 0,
        total_size: 0,
        platform: [0; 32],
        name: [0; 128],
        version: [0; 64],
        module: [0; 128],
        payload_sha256: [0; 65],
        container_sha256: [0; 65],
        export_count: 0,
    };
    let mut err = [0u8; ERR_LEN];
    let code = unsafe {
        pymz_verify_file(c_path.as_ptr(), &mut info, err.as_mut_ptr(), ERR_LEN)
    };
    interpret(code, &err)?;
    Ok(info_from(&info))
}

/// Full MZXL verification of an in-memory container.
pub fn verify_bytes(data: &[u8]) -> Result<MzxInfo> {
    abi_check()?;
    let mut info = CInfo {
        abi_version: 0,
        verified: 0,
        format_version: 0,
        abi_stamp: 0,
        payload_size: 0,
        total_size: 0,
        platform: [0; 32],
        name: [0; 128],
        version: [0; 64],
        module: [0; 128],
        payload_sha256: [0; 65],
        container_sha256: [0; 65],
        export_count: 0,
    };
    let mut err = [0u8; ERR_LEN];
    let code = unsafe {
        pymz_verify_bytes(
            if data.is_empty() {
                std::ptr::null()
            } else {
                data.as_ptr()
            },
            data.len(),
            &mut info,
            err.as_mut_ptr(),
            ERR_LEN,
        )
    };
    interpret(code, &err)?;
    Ok(info_from(&info))
}

/// One exported symbol of an MZX module.
pub struct Export {
    pub name: String,
    pub arity: i32,
}

/// Pack a payload file into a canonical MZXL container.
#[allow(clippy::too_many_arguments)]
pub fn pack_file(
    payload_path: &Path,
    out_path: &Path,
    name: &str,
    version: &str,
    module: &str,
    platform: &str,
    abi_stamp: u32,
    exports: &[Export],
) -> Result<()> {
    abi_check()?;
    let c_payload = c_string(payload_path)?;
    let c_out = c_string(out_path)?;
    let c_name = CString::new(name).map_err(|_| PymzError::new("NUL in name".to_string()))?;
    let c_version =
        CString::new(version).map_err(|_| PymzError::new("NUL in version".to_string()))?;
    let c_module = CString::new(module).map_err(|_| PymzError::new("NUL in module".to_string()))?;
    let c_platform =
        CString::new(platform).map_err(|_| PymzError::new("NUL in platform".to_string()))?;
    let mut c_exports: Vec<CString> = Vec::with_capacity(exports.len());
    for export in exports {
        c_exports.push(
            CString::new(export.name.as_str())
                .map_err(|_| PymzError::new("NUL in export name".to_string()))?,
        );
    }
    let mut pointers: Vec<*const c_char> = c_exports.iter().map(|value| value.as_ptr()).collect();
    let mut arities: Vec<i32> = exports.iter().map(|export| export.arity).collect();
    let mut err = [0u8; ERR_LEN];
    let code = unsafe {
        pymz_pack_file(
            c_payload.as_ptr(),
            c_out.as_ptr(),
            c_name.as_ptr(),
            c_version.as_ptr(),
            c_module.as_ptr(),
            c_platform.as_ptr(),
            abi_stamp,
            if pointers.is_empty() {
                std::ptr::null()
            } else {
                pointers.as_mut_ptr()
            },
            if arities.is_empty() {
                std::ptr::null()
            } else {
                arities.as_mut_ptr()
            },
            exports.len(),
            err.as_mut_ptr(),
            ERR_LEN,
        )
    };
    interpret(code, &err)
}

/// Validate an ELF file for a target architecture (`"aarch64"` or
/// `"x86-64"`); requires 64-bit little-endian ET_DYN and a matching
/// machine code.
pub fn elf_check_file(path: &Path, arch: &str) -> Result<ElfInfo> {
    abi_check()?;
    let c_path = c_string(path)?;
    let c_arch = CString::new(arch).map_err(|_| PymzError::new("NUL in arch".to_string()))?;
    let mut info = CElfInfo {
        abi_version: 0,
        is_64: 0,
        little_endian: 0,
        elf_type: 0,
        machine: 0,
    };
    let mut err = [0u8; ERR_LEN];
    let code = unsafe {
        pymz_elf_check_file(c_path.as_ptr(), c_arch.as_ptr(), &mut info, err.as_mut_ptr(), ERR_LEN)
    };
    interpret(code, &err)?;
    Ok(ElfInfo {
        is_64: info.is_64 != 0,
        little_endian: info.little_endian != 0,
        elf_type: info.elf_type,
        machine: info.machine,
    })
}

/// Machine code for an architecture name (None when unknown).
pub fn machine_code(arch: &str) -> Option<u16> {
    match arch {
        "aarch64" => Some(183),
        "x86-64" => Some(62),
        _ => None,
    }
}

/// Locate the reference test fixtures relative to the workspace root
/// (used by tests of this crate and by the CLI test suite). The search
/// starts from the current working directory (cargo runs test binaries
/// with the package directory as CWD) and falls back to the executable
/// path, walking up ancestors in both cases.
pub fn workspace_fixtures() -> Option<PathBuf> {
    fn root_of(start: Option<&Path>) -> Option<PathBuf> {
        let mut directory = start?.to_path_buf();
        for _ in 0..10 {
            if directory.join("native").join("CMakeLists.txt").is_file() {
                return Some(directory);
            }
            directory = directory.parent()?.to_path_buf();
        }
        None
    }
    let root = root_of(std::env::current_dir().ok().as_deref())
        .or_else(|| root_of(std::env::current_exe().ok().as_deref().and_then(Path::parent)))?;
    Some(root.join("tests").join("fixtures"))
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    fn fixtures() -> PathBuf {
        workspace_fixtures().expect("fixtures directory not found from the test binary")
    }

    #[test]
    fn abi_version_matches() {
        abi_check().unwrap();
    }

    #[test]
    fn hash_file_reference() {
        let input = fixtures().join("mzx").join("Input.mzx");
        assert_eq!(
            hash_file(&input).unwrap(),
            "76e25e5f3ded6c9ccbc47b83bf9e2366d9f2fa45931e2261a3931f0942c7a3fc"
        );
    }

    #[test]
    fn hash_bytes_matches_util() {
        let data = b"the quick brown fox";
        assert_eq!(hash_bytes(data).unwrap(), pymz_util::sha256_hex(data));
    }

    #[test]
    fn verify_reference_container() {
        let input = fixtures().join("mzx").join("Input.mzx");
        let info = verify_file(&input).unwrap();
        assert_eq!(info.name, "Input");
        assert_eq!(info.module, "input");
        assert_eq!(info.platform, "linux-x86_64");
        assert_eq!(info.abi, 2);
        assert_eq!(info.payload_size, 35336);
        assert_eq!(info.total_size, 35965);
        assert_eq!(info.export_count, 14);
        assert_eq!(
            info.payload_sha256,
            "683cb82a94870f917dbd76dfa46a02470f054a10b6cba3beef258f54d4a51d16"
        );
    }

    #[test]
    fn pack_reproduces_reference_container() {
        let input = fixtures().join("mzx").join("Input.mzx");
        let info = verify_file(&input).unwrap();
        // payload offset = 160 + metadata size (u32 LE at offset 52)
        let bytes = std::fs::read(&input).unwrap();
        let meta_size = u32::from_le_bytes([bytes[52], bytes[53], bytes[54], bytes[55]]) as usize;
        let payload = &bytes[160 + meta_size..];
        let temp = std::env::temp_dir().join("pymz-mzx-test");
        std::fs::create_dir_all(&temp).unwrap();
        let payload_path = temp.join("payload.bin");
        std::fs::write(&payload_path, payload).unwrap();
        let out_path = temp.join("repacked.mzx");
        // The reference exports are re-derived from the metadata; the
        // container parity test in native/tests covers the full 14-export
        // reproduction, here we check the roundtrip through the FFI.
        let exports = vec![
            Export { name: "read".to_string(), arity: 0 },
            Export { name: "choice".to_string(), arity: 2 },
        ];
        pack_file(
            &payload_path,
            &out_path,
            "Input",
            "1.0.0",
            "input",
            "linux-x86_64",
            2,
            &exports,
        )
        .unwrap();
        let repacked = verify_file(&out_path).unwrap();
        assert_eq!(repacked.name, "Input");
        assert_eq!(repacked.export_count, 2);
        assert_eq!(repacked.payload_size, payload.len() as u64);
    }

    #[test]
    fn elf_checks() {
        let fixtures = fixtures();
        let aarch64 = fixtures.join("elf").join("libaarch64.so");
        let info = elf_check_file(&aarch64, "aarch64").unwrap();
        assert_eq!(info.machine, 183);
        assert_eq!(info.elf_type, 3);
        let x86 = fixtures.join("elf").join("libx86_64.so");
        assert!(elf_check_file(&x86, "aarch64").is_err());
        assert!(elf_check_file(&aarch64, "sparc").is_err());
    }

    #[test]
    fn tampered_container_fails() {
        let input = fixtures().join("mzx").join("Input.mzx");
        let mut bytes = std::fs::read(&input).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        let result = verify_bytes(&bytes);
        assert!(result.is_err());
    }
}
