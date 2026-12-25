//! Toolchain detection: identity strings for the C++ compiler, Cython,
//! and the linker selection (LLD only when actually present).
//!
//! Identity strings feed the artifact cache key, so any toolchain change
//! invalidates cached artifacts exactly like in the Python reference
//! implementation.

use std::process::Command;

use pymz_util::sha256_hex;

/// Probed toolchain summary.
#[derive(Debug, Clone)]
pub struct ToolchainInfo {
    /// Compiler executable path (None when not found).
    pub compiler: Option<String>,
    /// First line of `--version` (or "unknown").
    pub compiler_id: String,
    /// Cython executable path (None when not found).
    pub cython: Option<String>,
    /// Cython version string (or "unknown").
    pub cython_id: String,
    /// "lld" when LLD is selected, else "default".
    pub linker: String,
}

fn which(program: &str) -> Option<String> {
    if program.contains('/') {
        return if std::path::Path::new(program).is_file() {
            Some(program.to_string())
        } else {
            None
        };
    }
    let path = std::env::var("PATH").unwrap_or_default();
    for directory in path.split(':') {
        if directory.is_empty() {
            continue;
        }
        let candidate = std::path::Path::new(directory).join(program);
        if candidate.is_file() {
            return Some(candidate.display().to_string());
        }
    }
    None
}

fn first_version_line(program: &str, args: &[&str]) -> String {
    match Command::new(program).args(args).output() {
        Ok(output) => {
            let text = if output.stdout.is_empty() {
                String::from_utf8_lossy(&output.stderr).to_string()
            } else {
                String::from_utf8_lossy(&output.stdout).to_string()
            };
            let line = text.lines().next().unwrap_or("").trim();
            if line.is_empty() {
                "unknown".to_string()
            } else {
                line.to_string()
            }
        }
        Err(_) => "unknown".to_string(),
    }
}

/// True when `ld.lld`/`lld` is on PATH or `MZPY_LINKER` forces it.
/// `MZPY_LINKER=none|default` disables LLD selection.
pub fn lld_available() -> bool {
    let override_linker = std::env::var("MZPY_LINKER").unwrap_or_default();
    let trimmed = override_linker.trim().to_ascii_lowercase();
    if trimmed == "none" || trimmed == "default" {
        return false;
    }
    if !trimmed.is_empty() {
        return true;
    }
    which("ld.lld").is_some() || which("lld").is_some()
}

/// Select the linker: "lld" only when available, otherwise the platform
/// default.
pub fn select_linker() -> String {
    if lld_available() {
        "lld".to_string()
    } else {
        "default".to_string()
    }
}

/// Resolve the compiler executable: explicit argument, `$CXX`, then
/// `c++`/`g++`/`clang++` on PATH.
pub fn find_compiler(explicit: Option<&str>) -> Option<String> {
    if let Some(name) = explicit {
        return which(name);
    }
    if let Ok(environment) = std::env::var("CXX") {
        if !environment.is_empty() {
            if let Some(found) = which(&environment) {
                return Some(found);
            }
        }
    }
    which("c++").or_else(|| which("g++")).or_else(|| which("clang++"))
}

/// Resolve the Cython executable.
pub fn find_cython() -> Option<String> {
    if let Ok(environment) = std::env::var("MZPY_CYTHON") {
        if !environment.is_empty() {
            if let Some(found) = which(&environment) {
                return Some(found);
            }
        }
    }
    which("cython")
}

/// Probe the configured toolchain (identities + linker selection).
pub fn probe_toolchain(explicit_compiler: Option<&str>) -> ToolchainInfo {
    let compiler = find_compiler(explicit_compiler);
    let compiler_id = match &compiler {
        Some(path) => first_version_line(path, &["--version"]),
        None => "unknown".to_string(),
    };
    let cython = find_cython();
    let cython_id = match &cython {
        Some(path) => first_version_line(path, &["--version"]),
        None => "unknown".to_string(),
    };
    ToolchainInfo {
        compiler,
        compiler_id,
        cython,
        cython_id,
        linker: select_linker(),
    }
}

/// Toolchain fingerprint (SHA-256 over the identities) recorded in
/// manifests and contributing to cache keys.
pub fn toolchain_signature(info: &ToolchainInfo) -> String {
    let text = format!(
        "compiler={}\ncython={}\nlinker={}\n",
        info.compiler_id, info.cython_id, info.linker
    );
    sha256_hex(text.as_bytes())
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lld_absent_by_default_in_clean_path() {
        // This test only asserts the env-override behavior, since a real
        // host may legitimately have ld.lld installed.
        let saved = std::env::var("MZPY_LINKER").ok();
        std::env::set_var("MZPY_LINKER", "none");
        assert!(!lld_available());
        assert_eq!(select_linker(), "default");
        match saved {
            Some(value) => std::env::set_var("MZPY_LINKER", value),
            None => std::env::remove_var("MZPY_LINKER"),
        }
    }

    #[test]
    fn lld_forced_by_env() {
        let saved = std::env::var("MZPY_LINKER").ok();
        std::env::set_var("MZPY_LINKER", "lld");
        assert!(lld_available());
        assert_eq!(select_linker(), "lld");
        match saved {
            Some(value) => std::env::set_var("MZPY_LINKER", value),
            None => std::env::remove_var("MZPY_LINKER"),
        }
    }

    #[test]
    fn signature_is_stable_and_sensitive() {
        let info = ToolchainInfo {
            compiler: Some("/usr/bin/g++".to_string()),
            compiler_id: "g++ 12.2.0".to_string(),
            cython: Some("/usr/bin/cython".to_string()),
            cython_id: "Cython 3.3.2".to_string(),
            linker: "default".to_string(),
        };
        let first = toolchain_signature(&info);
        let second = toolchain_signature(&info);
        assert_eq!(first, second);
        let mut changed = info.clone();
        changed.compiler_id = "clang 18.0.0".to_string();
        assert_ne!(first, toolchain_signature(&changed));
    }

    #[test]
    fn probe_reports_unknown_for_missing_tools() {
        let info = probe_toolchain(Some("/definitely/not/a/real/compiler"));
        assert_eq!(info.compiler_id, "unknown");
    }
}
