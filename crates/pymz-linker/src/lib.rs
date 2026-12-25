//! Target registry and host matching (ported byte-for-byte in behavior
//! from the Python `targets.py`).

use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

/// A build target descriptor.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub name: &'static str,
    pub system: &'static str,
    pub machine: &'static str,
    pub triple: &'static str,
    pub label: &'static str,
}

pub const TARGETS: &[Target] = &[
    Target {
        name: "linux-aarch64",
        system: "Linux",
        machine: "aarch64",
        triple: "aarch64-linux-gnu",
        label: "Linux ARM64",
    },
    Target {
        name: "android-arm64",
        system: "Android",
        machine: "aarch64",
        triple: "aarch64-linux-android",
        label: "Android ARM64",
    },
];

/// Resolve a target by canonical name or alias.
pub fn get_target(name: &str) -> Result<Target, String> {
    let canonical = match name {
        "linux-arm64" | "aarch64-linux" => "linux-aarch64",
        "android-aarch64" => "android-arm64",
        other => other,
    };
    for target in TARGETS {
        if target.name == canonical {
            return Ok(target.clone());
        }
    }
    let supported: Vec<&str> = TARGETS.iter().map(|target| target.name).collect();
    Err(format!(
        "Unsupported target: {name} (supported: {})",
        supported.join(", ")
    ))
}

pub fn target_triple(name: &str) -> Result<&'static str, String> {
    Ok(get_target(name)?.triple)
}

struct HostInfo {
    system: String,
    machine: String,
    android: bool,
}

fn host_info() -> &'static HostInfo {
    static HOST: OnceLock<HostInfo> = OnceLock::new();
    HOST.get_or_init(|| {
        let system = uname(&["-s"]).unwrap_or_else(|| "Unknown".to_string());
        let machine = uname(&["-m"]).unwrap_or_else(|| "unknown".to_string());
        let machine = if machine == "arm64" {
            "aarch64".to_string()
        } else {
            machine
        };
        let android = std::env::var("ANDROID_ROOT").is_ok();
        HostInfo {
            system,
            machine,
            android,
        }
    })
}

fn uname(args: &[&str]) -> Option<String> {
    let output = Command::new("uname").args(args).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// True when the build host can natively produce code for the target.
pub fn host_matches(target: &Target) -> bool {
    let host = host_info();
    if target.name == "android-arm64" {
        return host.system == "Linux" && host.android;
    }
    host.system == target.system && host.machine == target.machine
}

/// The supported target matching the build host, if any.
pub fn default_host_target() -> Option<Target> {
    for target in TARGETS {
        if host_matches(target) {
            return Some(target.clone());
        }
    }
    None
}

/// Deployment tree path for one module artifact, `.py` replaced by
/// `.so` — byte-identical semantics to the Python
/// `_deployment_relpath`: in package-directory mode the first path
/// component (the package root directory) is dropped because the
/// deployment tree re-adds it.
pub fn deployment_relpath(relpath: &str, single_file: bool) -> String {
    let path = Path::new(relpath);
    if single_file {
        return path.with_extension("so").to_string_lossy().to_string();
    }
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    // Drop the package root directory (first component).
    let stripped = parent
        .strip_prefix(parent.iter().next().unwrap_or_default())
        .unwrap_or_else(|_| Path::new(""));
    stripped
        .join(path.file_name().unwrap_or_default())
        .with_extension("so")
        .to_string_lossy()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_and_aliases() {
        assert_eq!(get_target("linux-aarch64").unwrap().triple, "aarch64-linux-gnu");
        assert_eq!(get_target("linux-arm64").unwrap().name, "linux-aarch64");
        assert_eq!(get_target("aarch64-linux").unwrap().name, "linux-aarch64");
        assert!(get_target("linux-x86_64").is_err());
        let message = get_target("bogus").unwrap_err();
        assert!(message.contains("Unsupported target: bogus"));
    }

    #[test]
    fn deployment_relpaths() {
        // Package directory mode: the first component is dropped.
        assert_eq!(deployment_relpath("mypackage/math/fast.py", false), "math/fast.so");
        assert_eq!(deployment_relpath("mypackage/__init__.py", false), "__init__.so");
        assert_eq!(deployment_relpath("mypackage/utils/helper.py", false), "utils/helper.so");
        // Single-file mode: the module is the deployment root.
        assert_eq!(deployment_relpath("script.py", true), "script.so");
    }
}
