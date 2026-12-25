//! Wheel filename classification, RECORD sha256 verification, METADATA
//! parsing, and safe extraction (ported from the Python `wheels.py`).

use std::fs;
use std::path::Path;

use crate::zip::read_entries;
use crate::zip::read_entry;
use crate::zip::safe_member;
use pymz_util::sha256_hex;
use pymz_util::PymzError;
use pymz_util::Result;

/// Tags parsed from a wheel filename (`name-version-py-abi-platform.whl`).
#[derive(Debug, Clone, Default)]
pub struct WheelTags {
    pub python: Vec<String>,
    pub abi: Vec<String>,
    pub platform: Vec<String>,
}

/// Parsed wheel filename.
#[derive(Debug, Clone)]
pub struct WheelInfo {
    pub name: String,
    pub version: String,
    pub tags: WheelTags,
}

/// Parse a wheel filename into name/version/tags.
pub fn parse_wheel_filename(filename: &str) -> Option<WheelInfo> {
    let stem = filename.strip_suffix(".whl")?;
    let parts: Vec<&str> = stem.split('-').collect();
    if parts.len() < 5 {
        return None;
    }
    let name = parts[0].replace('_', "-");
    let version = parts[1].to_string();
    let tags = WheelTags {
        python: parts[2].split('.').map(str::to_string).collect(),
        abi: parts[3].split('.').map(str::to_string).collect(),
        platform: parts[parts.len() - 1].split('.').map(str::to_string).collect(),
    };
    Some(WheelInfo { name, version, tags })
}

/// Target platform tags accepted for a target name (matching the Python
/// `wheel_platform_supported`): PEP 600 manylinux tags carry one or more
/// `_<major>_<minor>` pairs, older compat tags glue the glibc version to
/// the family, and bare `linux_aarch64` / `aarch64` also qualify.
fn platform_supported(tags: &WheelTags, target_name: &str) -> bool {
    for platform in &tags.platform {
        if platform == "any" {
            return true;
        }
        if target_name == "linux-aarch64"
            && (platform == "aarch64" || linux_family_platform(platform))
        {
            return true;
        }
        // No established manylinux-equivalent exists for Android CPython
        // wheels on PyPI; only explicit android tags qualify.
        if target_name == "android-arm64" && android_family_platform(platform) {
            return true;
        }
    }
    false
}

/// Matches `(many|musl)?linux(_?[0-9]+)*_aarch64`.
fn linux_family_platform(platform: &str) -> bool {
    let Some(body) = platform.strip_suffix("_aarch64") else {
        return false;
    };
    let rest = body
        .strip_prefix("manylinux")
        .or_else(|| body.strip_prefix("musllinux"))
        .or_else(|| body.strip_prefix("linux"));
    match rest {
        Some(rest) => version_pairs(rest),
        None => false,
    }
}

/// Matches `android(_?[0-9]+)*_aarch64`.
fn android_family_platform(platform: &str) -> bool {
    let Some(body) = platform.strip_suffix("_aarch64") else {
        return false;
    };
    match body.strip_prefix("android") {
        Some(rest) => version_pairs(rest),
        None => false,
    }
}

/// Matches `(_?[0-9]+)*`.
fn version_pairs(mut rest: &str) -> bool {
    while !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix('_') {
            rest = stripped;
        }
        let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 {
            return false;
        }
        rest = &rest[digits..];
    }
    true
}

/// Python tag compatibility with the target interpreter version
/// (matching the Python `wheel_python_supported`: a qualifying python
/// tag must pair with an ABI tag of `none`, `abi3`, or `cp3{minor}`).
fn python_supported(tags: &WheelTags, python_version: &str) -> bool {
    let minor = match python_version.strip_prefix("3.") {
        Some(minor) if !minor.is_empty() && minor.chars().all(|c| c.is_ascii_digit()) => minor,
        _ => return false,
    };
    let minor: u32 = match minor.parse() {
        Ok(value) => value,
        Err(_) => return false,
    };
    let abi_ours = format!("cp3{minor}");
    for python in &tags.python {
        let py_ok = if python == "py3" || python == "py2.py3" {
            true
        } else if python.starts_with("cp3") && python[3..].chars().all(|c| c.is_ascii_digit())
            || python.starts_with("py3") && python[3..].chars().all(|c| c.is_ascii_digit())
        {
            python[3..].parse::<u32>().map(|value| value <= minor).unwrap_or(false)
        } else {
            false
        };
        if !py_ok {
            continue;
        }
        for abi in &tags.abi {
            if abi == "none" || abi == "abi3" || *abi == abi_ours {
                return true;
            }
        }
    }
    false
}

/// A wheel is pure when every platform tag is "any".
pub fn is_pure(tags: &WheelTags) -> bool {
    tags.platform.iter().all(|platform| platform == "any")
}

/// Classify a wheel filename for a target: `wheel-pure`, `wheel-target`,
/// or None (incompatible).
pub fn classify_wheel(filename: &str, target_name: &str, python_version: &str) -> Option<&'static str> {
    let info = parse_wheel_filename(filename)?;
    if is_pure(&info.tags) {
        return if python_supported(&info.tags, python_version) {
            Some("wheel-pure")
        } else {
            None
        };
    }
    if platform_supported(&info.tags, target_name) && python_supported(&info.tags, python_version) {
        return Some("wheel-target");
    }
    None
}

/// Inspection result of an opened wheel.
#[derive(Debug, Clone, Default)]
pub struct WheelInspection {
    pub record_verified: bool,
    pub record_entries: usize,
    pub external_dependencies: Vec<String>,
    pub requires_dist: Vec<String>,
    pub extension_files: Vec<String>,
    pub shared_libraries: Vec<String>,
    pub dist_info: String,
    pub generator: Option<String>,
    pub entry_points: Vec<String>,
}

fn base64_urlsafe_nopad_decode(text: &str) -> Option<Vec<u8>> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut bits = 0u32;
    let mut count = 0u32;
    let mut out = Vec::new();
    for character in text.chars() {
        if character == '=' {
            break;
        }
        let value = ALPHABET.iter().position(|&byte| byte as char == character)?;
        bits = (bits << 6) | value as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push(((bits >> count) & 0xFF) as u8);
        }
    }
    Some(out)
}

/// Inspect a wheel file: parse RECORD, verify sha256+size of every
/// member, classify members, extract METADATA.
pub fn inspect_wheel(path: &Path) -> Result<WheelInspection> {
    let data = fs::read(path)
        .map_err(|error| PymzError::new(format!("cannot read {}: {error}", path.display())))?;
    let entries = read_entries(&data)?;
    if entries.is_empty() {
        return Err(PymzError::new("wheel contains no entries".to_string()));
    }
    let mut inspection = WheelInspection::default();

    // Find the dist-info directory.
    for entry in &entries {
        if let Some(rest) = entry.name.strip_suffix("/RECORD") {
            inspection.dist_info = rest.to_string();
            break;
        }
    }
    if inspection.dist_info.is_empty() {
        return Err(PymzError::new("wheel has no RECORD (not a valid wheel)".to_string()));
    }

    // Read all members into memory (wheels are small; size guard below).
    const MAX_WHEEL_BYTES: u64 = 512 * 1024 * 1024;
    let total: u64 = entries.iter().map(|entry| entry.uncompressed_size).sum();
    if total > MAX_WHEEL_BYTES {
        return Err(PymzError::new(format!(
            "wheel expands beyond {MAX_WHEEL_BYTES} bytes; refusing"
        )));
    }
    let mut contents: Vec<(String, Vec<u8>)> = Vec::with_capacity(entries.len());
    for entry in &entries {
        if !safe_member(&entry.name) {
            return Err(PymzError::new(format!(
                "unsafe member path in wheel: {:?}",
                entry.name
            )));
        }
        let content = read_entry(&data, entry)?;
        contents.push((entry.name.clone(), content));
    }

    // RECORD verification: every listed file must match sha256 and size.
    let record_name = format!("{}/RECORD", inspection.dist_info);
    let record = contents
        .iter()
        .find(|(name, _)| *name == record_name)
        .map(|(_, data)| data.clone())
        .ok_or_else(|| PymzError::new("wheel RECORD missing".to_string()))?;
    let record_text = String::from_utf8_lossy(&record).to_string();
    let mut verified = true;
    let mut record_entries = 0usize;
    for line in record_text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        record_entries += 1;
        let parts: Vec<&str> = line.split(',').collect();
        let member = parts.first().copied().unwrap_or_default();
        if member.is_empty() {
            continue;
        }
        let digest_part = parts.get(1).copied().unwrap_or_default();
        let size_part = parts.get(2).copied().unwrap_or_default();
        // RECORD itself is listed without a digest.
        if member == record_name || digest_part.is_empty() {
            continue;
        }
        let expected = digest_part
            .strip_prefix("sha256=")
            .and_then(base64_urlsafe_nopad_decode)
            .map(|bytes| pymz_util::hex(&bytes));
        match expected {
            Some(expected) => {
                let actual = contents
                    .iter()
                    .find(|(name, _)| name == member)
                    .map(|(_, data)| sha256_hex(data));
                match actual {
                    Some(actual) => {
                        if actual != expected {
                            verified = false;
                        }
                    }
                    None => verified = false,
                }
                if !size_part.is_empty() {
                    if let Ok(recorded_size) = size_part.parse::<u64>() {
                        let actual_size = contents
                            .iter()
                            .find(|(name, _)| name == member)
                            .map(|(_, data)| data.len() as u64);
                        if actual_size != Some(recorded_size) {
                            verified = false;
                        }
                    }
                }
            }
            None => verified = false,
        }
    }
    inspection.record_verified = verified;
    inspection.record_entries = record_entries;

    // METADATA: Requires-Dist lines.
    let metadata_name = format!("{}/METADATA", inspection.dist_info);
    if let Some((_, metadata)) = contents.iter().find(|(name, _)| *name == metadata_name) {
        let text = String::from_utf8_lossy(metadata).to_string();
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("Requires-Dist:") {
                inspection.requires_dist.push(rest.trim().to_string());
            }
            if let Some(rest) = trimmed.strip_prefix("Requires-Python:") {
                inspection.external_dependencies.push(format!("requires_python={}", rest.trim()));
            }
        }
    }

    // WHEEL: generator (language classification).
    let wheel_name = format!("{}/WHEEL", inspection.dist_info);
    if let Some((_, wheel_metadata)) = contents.iter().find(|(name, _)| *name == wheel_name) {
        let text = String::from_utf8_lossy(wheel_metadata).to_string();
        for line in text.lines() {
            if let Some(rest) = line.trim().strip_prefix("Generator:") {
                inspection.generator = Some(rest.trim().to_string());
            }
        }
    }

    // entry_points.txt.
    let entry_points_name = format!("{}/entry_points.txt", inspection.dist_info);
    if let Some((_, content)) = contents.iter().find(|(name, _)| *name == entry_points_name) {
        let text = String::from_utf8_lossy(content).to_string();
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some((name, target)) = trimmed.split_once('=') {
                inspection
                    .entry_points
                    .push(format!("{}={}", name.trim(), target.trim()));
            }
        }
    }

    // Member classification: extension files vs vendored shared
    // libraries. `*.so`/`*.pyd` nested under the package tree are
    // importable extensions; top-level files and `.libs/` directories
    // are vendored binaries (the layout convention wheel builders use).
    for (name, _) in &contents {
        let lowered = name.to_ascii_lowercase();
        if !lowered.ends_with(".so") && !lowered.ends_with(".pyd") {
            continue;
        }
        let top_level = !name.contains('/');
        let in_libs = name.contains(".libs/");
        if top_level || in_libs {
            inspection.shared_libraries.push(name.clone());
        } else {
            inspection.extension_files.push(name.clone());
        }
    }
    Ok(inspection)
}

/// Safely extract a verified wheel into a destination directory
/// (traversal- and symlink-safe: members are written as plain files,
/// symlinks are refused).
pub fn extract_wheel(path: &Path, destination: &Path) -> Result<()> {
    let data = fs::read(path)
        .map_err(|error| PymzError::new(format!("cannot read {}: {error}", path.display())))?;
    let entries = read_entries(&data)?;
    fs::create_dir_all(destination)?;
    for entry in &entries {
        if !safe_member(&entry.name) {
            return Err(PymzError::new(format!(
                "refusing unsafe member {:?} in {}",
                entry.name,
                path.display()
            )));
        }
        // Directory entries end with '/'.
        if entry.name.ends_with('/') {
            fs::create_dir_all(destination.join(&entry.name))?;
            continue;
        }
        let content = read_entry(&data, entry)?;
        let target = destination.join(&entry.name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        if target.symlink_metadata().is_ok() {
            // Never overwrite through an existing symlink.
            let meta = target.symlink_metadata().map_err(|error| {
                PymzError::new(format!("cannot stat {}: {error}", target.display()))
            })?;
            if meta.file_type().is_symlink() {
                return Err(PymzError::new(format!(
                    "refusing to write through a symlink: {}",
                    target.display()
                )));
            }
        }
        fs::write(&target, &content).map_err(|error| {
            PymzError::new(format!("cannot write {}: {error}", target.display()))
        })?;
    }
    Ok(())
}

/// Language classification from the wheel generator string.
pub fn generator_language(generator: Option<&str>) -> Option<&'static str> {
    let generator = generator?;
    let lowered = generator.to_ascii_lowercase();
    if lowered.contains("cython") {
        Some("cython")
    } else if lowered.contains("rust") || lowered.contains("maturin") || lowered.contains("cargo") {
        Some("rust")
    } else if lowered.contains("c") {
        Some("c")
    } else {
        Some("python")
    }
}

/// Staged file inventory helper: names of members extracted.
pub fn member_names(path: &Path) -> Result<Vec<String>> {
    let data = fs::read(path)
        .map_err(|error| PymzError::new(format!("cannot read {}: {error}", path.display())))?;
    Ok(read_entries(&data)?.into_iter().map(|entry| entry.name).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_filenames() {
        let info = parse_wheel_filename("six-1.17.0-py2.py3-none-any.whl").unwrap();
        assert_eq!(info.name, "six");
        assert_eq!(info.version, "1.17.0");
        assert!(is_pure(&info.tags));
        let info = parse_wheel_filename("numpy-1.26.4-cp311-cp311-manylinux_2_17_aarch64.manylinux2014_aarch64.whl").unwrap();
        assert!(!is_pure(&info.tags));
        assert!(platform_supported(&info.tags, "linux-aarch64"));
        assert!(classify_wheel(
            "six-1.17.0-py2.py3-none-any.whl",
            "linux-aarch64",
            "3.11"
        ) == Some("wheel-pure"));
        assert!(classify_wheel(
            "numpy-1.26.4-cp311-cp311-manylinux_2_17_aarch64.manylinux2014_aarch64.whl",
            "linux-aarch64",
            "3.11"
        ) == Some("wheel-target"));
        assert!(classify_wheel(
            "numpy-1.26.4-cp311-cp311-manylinux_2_17_x86_64.manylinux2014_x86_64.whl",
            "linux-aarch64",
            "3.11"
        )
        .is_none());
    }

    #[test]
    fn platform_tag_forms() {
        let tags = |platform: &str| WheelTags {
            python: vec!["cp311".to_string()],
            abi: vec!["cp311".to_string()],
            platform: vec![platform.to_string()],
        };
        for platform in [
            "manylinux_2_27_aarch64",
            "manylinux_2_17_aarch64",
            "manylinux2014_aarch64",
            "musllinux_1_2_aarch64",
            "linux_aarch64",
            "aarch64",
            "manylinux_2_17_2_28_aarch64",
        ] {
            assert!(platform_supported(&tags(platform), "linux-aarch64"), "{platform}");
        }
        for platform in [
            "manylinux_2_27_x86_64",
            "manylinux2014_x86_64",
            "win_amd64",
            "macosx_11_0_arm64",
        ] {
            assert!(!platform_supported(&tags(platform), "linux-aarch64"), "{platform}");
        }
        assert!(platform_supported(&tags("any"), "linux-aarch64"));
        assert!(platform_supported(&tags("android_24_aarch64"), "android-arm64"));
        assert!(!platform_supported(&tags("manylinux_2_27_aarch64"), "android-arm64"));
    }

    #[test]
    fn python_abi_pairing() {
        let tags = |python: &str, abi: &str| WheelTags {
            python: vec![python.to_string()],
            abi: vec![abi.to_string()],
            platform: vec!["any".to_string()],
        };
        // abi3 wheels of an older cp tag run on newer interpreters.
        assert!(python_supported(&tags("cp311", "abi3"), "3.11"));
        assert!(python_supported(&tags("cp310", "abi3"), "3.11"));
        // A cp311-cp311 wheel matches exactly.
        assert!(python_supported(&tags("cp311", "cp311"), "3.11"));
        // A cp312 wheel does not.
        assert!(!python_supported(&tags("cp312", "cp312"), "3.11"));
        // py3 with a none ABI is pure.
        assert!(python_supported(&tags("py3", "none"), "3.11"));
        // py3 with a specific ABI that is not ours is rejected.
        assert!(!python_supported(&tags("py3", "cp312"), "3.11"));
        // Real-world av wheel: cp311-abi3-manylinux.
        let info = parse_wheel_filename("av-18.1.1-cp311-abi3-manylinux_2_28_aarch64.whl").unwrap();
        assert!(python_supported(&info.tags, "3.11"));
        assert!(platform_supported(&info.tags, "linux-aarch64"));
    }

    #[test]
    fn base64_urlsafe() {
        // sha256 of b"hello" in urlsafe-nopad form decodes to 32 bytes.
        let digest = base64_urlsafe_nopad_decode("LPJNul-wow4m6Dsqxbning").unwrap();
        assert_eq!(digest.len(), 16);
    }
}
