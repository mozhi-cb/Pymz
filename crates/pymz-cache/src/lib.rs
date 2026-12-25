//! Content-addressed build artifact cache.
//!
//! The cache stores compiled per-module artifacts keyed by a SHA-256 over
//! everything that can change the output: the module source bytes, the
//! dotted module name, the Cython version, the compiler identity, the
//! optimization level and extra flags, the target triple, the linker
//! selection, and the Pymz version. The key derivation is byte-exact
//! with the Python reference implementation (validated by differential
//! tests), so a shared cache directory works across implementations.
//!
//! Writes are atomic (temp file + rename) and concurrency-safe.

use std::fs;
use std::path::Path;
use std::path::PathBuf;

use pymz_util::atomic_write;
use pymz_util::sha256_hex;
use pymz_util::PymzError;
use pymz_util::Result;

/// Cache root: `$MZPY_CACHE_DIR`, else `$XDG_CACHE_HOME/pymz/cc`, else
/// `~/.cache/pymz/cc`.
pub fn cache_root() -> PathBuf {
    if let Ok(override_dir) = std::env::var("MZPY_CACHE_DIR") {
        if !override_dir.is_empty() {
            return PathBuf::from(override_dir);
        }
    }
    let base = std::env::var("XDG_CACHE_HOME")
        .ok()
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|home| PathBuf::from(home).join(".cache"))
        })
        .unwrap_or_else(|| PathBuf::from(".cache"));
    base.join("pymz").join("cc")
}

/// True when the path is a cache sidecar (`.meta`) rather than an artifact.
fn is_meta(path: &Path) -> bool {
    path.extension().map(|ext| ext == "meta").unwrap_or(false)
}

/// Inputs that fully determine one compiled module artifact.
#[derive(Debug, Clone)]
pub struct CacheKeyInputs<'a> {
    pub module: &'a str,
    pub source_bytes: &'a [u8],
    pub target_triple: &'a str,
    pub optimization: &'a str,
    pub extra_flags: &'a str,
    pub linker: &'a str,
    pub pymz_version: &'a str,
    pub cython_id: &'a str,
    pub compiler_id: &'a str,
}

/// SHA-256 cache key for one compiled module artifact (byte-exact with
/// the Python implementation: `pymz-artifact/1` domain separator, one
/// `key=value` line per field, then the raw source digest).
pub fn artifact_cache_key(inputs: &CacheKeyInputs) -> String {
    let mut hasher = pymz_util::Sha256::new();
    hasher.update(b"pymz-artifact/1\n");
    hasher.update(format!("module={}\n", inputs.module).as_bytes());
    hasher.update(format!("target={}\n", inputs.target_triple).as_bytes());
    hasher.update(format!("opt={}\n", inputs.optimization).as_bytes());
    hasher.update(format!("flags={}\n", inputs.extra_flags).as_bytes());
    hasher.update(format!("linker={}\n", inputs.linker).as_bytes());
    hasher.update(format!("pymz={}\n", inputs.pymz_version).as_bytes());
    hasher.update(format!("cython={}\n", inputs.cython_id).as_bytes());
    hasher.update(format!("compiler={}\n", inputs.compiler_id).as_bytes());
    hasher.update(b"source-sha256=");
    let source_digest = {
        let mut source_hasher = pymz_util::Sha256::new();
        source_hasher.update(inputs.source_bytes);
        source_hasher.finish()
    };
    hasher.update(&source_digest);
    let digest = hasher.finish();
    pymz_util::hex(&digest)
}

/// Cache statistics for `pymz cache stats`.
#[derive(Debug, Clone, Default)]
pub struct CacheStats {
    pub entries: usize,
    pub bytes: u64,
    pub hits: u64,
    pub misses: u64,
    pub directory: String,
}

/// Per-module compiled-artifact cache with usage accounting.
#[derive(Debug)]
pub struct BuildCache {
    root: PathBuf,
    enabled: bool,
    hits: u64,
    misses: u64,
}

impl BuildCache {
    pub fn new(enabled: bool) -> Self {
        BuildCache {
            root: cache_root(),
            enabled,
            hits: 0,
            misses: 0,
        }
    }

    pub fn with_root(enabled: bool, root: PathBuf) -> Self {
        BuildCache {
            root,
            enabled,
            hits: 0,
            misses: 0,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn hits(&self) -> u64 {
        self.hits
    }

    pub fn misses(&self) -> u64 {
        self.misses
    }

    fn entry_path(&self, key: &str) -> PathBuf {
        let shard = &key[..2.min(key.len())];
        self.root.join(shard).join(key)
    }

    /// Look up an artifact; a hit is counted only when the entry exists
    /// (and, when cheap, its size matches the recorded sidecar).
    pub fn get(&mut self, key: &str) -> Option<PathBuf> {
        if !self.enabled {
            self.misses += 1;
            return None;
        }
        let path = self.entry_path(key);
        if path.is_file() {
            let sidecar = path.with_extension("meta");
            if let Ok(recorded) = fs::read_to_string(&sidecar) {
                let expected: u64 = recorded.trim().parse().unwrap_or(0);
                if let Ok(metadata) = fs::metadata(&path) {
                    if expected > 0 && metadata.len() != expected {
                        // Corrupted entry: treat as a miss (it will be
                        // rewritten atomically on the next put).
                        self.misses += 1;
                        return None;
                    }
                }
            }
            self.hits += 1;
            Some(path)
        } else {
            self.misses += 1;
            None
        }
    }

    /// Store an artifact atomically (copy to temp, rename into place).
    pub fn put(&mut self, key: &str, artifact: &Path) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let data = fs::read(artifact).map_err(|error| {
            PymzError::new(format!("cannot read {}: {error}", artifact.display()))
        })?;
        let path = self.entry_path(key);
        atomic_write(&path, &data)?;
        let sidecar = path.with_extension("meta");
        atomic_write(&sidecar, format!("{}\n", data.len()).as_bytes())?;
        Ok(())
    }

    /// Statistics for the cache directory.
    pub fn stats(&self) -> CacheStats {
        let mut stats = CacheStats {
            directory: self.root.display().to_string(),
            ..CacheStats::default()
        };
        if let Ok(entries) = fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if let Ok(inner) = fs::read_dir(&path) {
                        for item in inner.flatten() {
                            let item_path = item.path();
                            if item_path.is_file() && !is_meta(&item_path) {
                                stats.entries += 1;
                                stats.bytes += item.metadata().map(|m| m.len()).unwrap_or(0);
                            }
                        }
                    }
                } else if path.is_file() && !is_meta(&path) {
                    stats.entries += 1;
                    stats.bytes += path.metadata().map(|m| m.len()).unwrap_or(0);
                }
            }
        }
        stats.hits = self.hits;
        stats.misses = self.misses;
        stats
    }

    /// Remove all cached artifacts; returns the number removed.
    pub fn clear(&self) -> Result<usize> {
        let mut removed = 0usize;
        if !self.root.is_dir() {
            return Ok(0);
        }
        for entry in fs::read_dir(&self.root)
            .map_err(|error| PymzError::new(format!("cache read: {error}")))?
            .flatten()
        {
            let path = entry.path();
            if path.is_dir() {
                if let Ok(inner) = fs::read_dir(&path) {
                    for item in inner.flatten() {
                        let item_path = item.path();
                        if item_path.is_file() {
                            let _ = fs::remove_file(&item_path);
                            if !is_meta(&item_path) {
                                removed += 1;
                            }
                        }
                    }
                }
                let _ = fs::remove_dir(&path);
            } else if path.is_file() && !is_meta(&path) {
                let _ = fs::remove_file(&path);
                removed += 1;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

/// Peak resident set size of this process in KiB (`VmHWM` from
/// /proc/self/status). Children (compiler subprocesses) are not
/// included; the difference vs. the Python implementation (rusage
/// RUSAGE_CHILDREN) is documented in the benchmark notes.
pub fn measure_peak_rss_kb() -> u64 {
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmHWM:") {
                let value: String = rest.chars().filter(|c| c.is_ascii_digit()).collect();
                if let Ok(kb) = value.parse::<u64>() {
                    return kb;
                }
            }
        }
    }
    0
}

/// SHA-256 helper re-exported for callers building cache keys.
pub fn sha256_of_file(path: &Path) -> Result<String> {
    pymz_util::sha256_file(path)
}

/// Convenience: hash of bytes (used in key derivation and tests).
pub fn sha256_of_bytes(bytes: &[u8]) -> String {
    sha256_hex(bytes)
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs<'a>(
        module: &'a str,
        source: &'a [u8],
    ) -> CacheKeyInputs<'a> {
        CacheKeyInputs {
            module,
            source_bytes: source,
            target_triple: "aarch64-linux-gnu",
            optimization: "2",
            extra_flags: "",
            linker: "default",
            pymz_version: "0.2.0",
            cython_id: "Cython 3.3.2",
            compiler_id: "g++ 12",
        }
    }

    #[test]
    fn key_is_stable_and_source_sensitive() {
        let first = artifact_cache_key(&inputs("pkg.mod", b"x = 1\n"));
        let second = artifact_cache_key(&inputs("pkg.mod", b"x = 1\n"));
        assert_eq!(first, second);
        let changed = artifact_cache_key(&inputs("pkg.mod", b"x = 2\n"));
        assert_ne!(first, changed);
    }

    #[test]
    fn key_changes_with_configuration() {
        let base = artifact_cache_key(&inputs("pkg.mod", b"x = 1\n"));
        let mut other = inputs("pkg.mod", b"x = 1\n");
        other.optimization = "3";
        assert_ne!(base, artifact_cache_key(&other));
        other = inputs("other.mod", b"x = 1\n");
        assert_ne!(base, artifact_cache_key(&other));
        other = inputs("pkg.mod", b"x = 1\n");
        other.compiler_id = "clang 18";
        assert_ne!(base, artifact_cache_key(&other));
        other = inputs("pkg.mod", b"x = 1\n");
        other.target_triple = "aarch64-linux-android";
        assert_ne!(base, artifact_cache_key(&other));
    }

    #[test]
    fn put_get_roundtrip_and_accounting() {
        let root = std::env::temp_dir().join("pymz-cache-test");
        let _ = fs::remove_dir_all(&root);
        let mut cache = BuildCache::with_root(true, root.clone());
        // The source artifact lives OUTSIDE the cache root so statistics
        // only ever count cached entries.
        let work = std::env::temp_dir().join("pymz-cache-test-work");
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(&work).unwrap();
        let artifact = work.join("src.so");
        fs::write(&artifact, b"\x7fELFartifact").unwrap();
        let key = artifact_cache_key(&inputs("pkg.mod", b"x = 1\n"));
        assert!(cache.get(&key).is_none());
        cache.put(&key, &artifact).unwrap();
        let cached = cache.get(&key).unwrap();
        assert_eq!(fs::read(&cached).unwrap(), b"\x7fELFartifact");
        // A repeat lookup is another hit (no miss).
        assert!(cache.get(&key).is_some());
        let stats = cache.stats();
        assert_eq!(stats.entries, 1);
        assert_eq!(stats.bytes, 12);
        assert_eq!(cache.hits(), 2);
        assert_eq!(cache.misses(), 1);
        let removed = cache.clear().unwrap();
        assert_eq!(removed, 1);
        assert_eq!(cache.stats().entries, 0);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn corrupted_entry_is_a_miss() {
        let root = std::env::temp_dir().join("pymz-cache-corrupt");
        let _ = fs::remove_dir_all(&root);
        let mut cache = BuildCache::with_root(true, root.clone());
        let work = std::env::temp_dir().join("pymz-cache-corrupt-work");
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(&work).unwrap();
        let artifact = work.join("src.so");
        fs::write(&artifact, b"\x7fELFartifact").unwrap();
        let key = artifact_cache_key(&inputs("pkg.mod", b"x = 1\n"));
        cache.put(&key, &artifact).unwrap();
        // Corrupt the artifact in place (same size, sidecar intact).
        let stored = cache.entry_path(&key);
        fs::write(&stored, b"\x7fELFcorrupt!").unwrap();
        assert!(cache.get(&key).is_some()); // same size: still trusted
        fs::write(&stored, b"short").unwrap();
        let mut fresh = BuildCache::with_root(true, root.clone());
        assert!(fresh.get(&key).is_none()); // size mismatch: miss
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn disabled_cache_never_stores() {
        let root = std::env::temp_dir().join("pymz-cache-disabled");
        let _ = fs::remove_dir_all(&root);
        let mut cache = BuildCache::with_root(false, root.clone());
        let work = std::env::temp_dir().join("pymz-cache-disabled-work");
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(&work).unwrap();
        let artifact = work.join("src.so");
        fs::write(&artifact, b"data").unwrap();
        cache.put("key", &artifact).unwrap();
        // Nothing was written into the cache root (it need not exist).
        assert!(!root.exists() || fs::read_dir(&root).unwrap().next().is_none());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn peak_rss_positive() {
        assert!(measure_peak_rss_kb() > 0);
    }
}
