//! Build profiles, parallel job resolution, and environment overrides.
//!
//! Profiles (`fast`, `release`, `debug`, `portable`) are layered on the
//! runtime modes (`native`, `embedded`, `restricted`) exactly like the
//! Python implementation: `--mode fast` selects native + O1, etc. An
//! explicit `-O` always wins over the profile default.

/// Resolve a `--mode` argument into (runtime mode, default optimization,
/// debug info). `portable` maps to the pending restricted mode.
pub fn resolve_profile(mode: &str, explicit_optimization: Option<&str>) -> (String, String, bool) {
    let profiles: &[(&str, &str, &str, bool)] = &[
        ("fast", "native", "1", false),
        ("release", "native", "2", false),
        ("debug", "native", "0", true),
    ];
    for (profile, runtime, optimization, debug) in profiles {
        if *profile == mode {
            let optimization = explicit_optimization
                .map(|value| value.to_string())
                .unwrap_or_else(|| optimization.to_string());
            return (runtime.to_string(), optimization, *debug);
        }
    }
    if mode == "portable" {
        // Runtime-free output: alias of the restricted mode (pending backend,
        // fails closed downstream).
        let optimization = explicit_optimization
            .map(|value| value.to_string())
            .unwrap_or_else(|| "3".to_string());
        return ("restricted".to_string(), optimization, false);
    }
    let optimization = explicit_optimization
        .map(|value| value.to_string())
        .unwrap_or_else(|| "3".to_string());
    (mode.to_string(), optimization, false)
}

/// Resolve a `--jobs` value: `auto` uses the CPU count capped at 8
/// (bounded for Android/proot safety), an integer is clamped to >= 1.
/// `MZPY_MAX_JOBS` caps the automatic (and only the automatic) choice.
pub fn resolve_jobs(jobs: &str) -> Result<usize, String> {
    let text = jobs.trim();
    if text.eq_ignore_ascii_case("auto") || text.is_empty() {
        let cpus = std::thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(1);
        let mut chosen = cpus.min(8);
        if let Ok(cap) = std::env::var("MZPY_MAX_JOBS") {
            if let Ok(cap) = cap.trim().parse::<usize>() {
                if cap >= 1 {
                    chosen = chosen.min(cap);
                }
            }
        }
        return Ok(chosen.max(1));
    }
    match text.parse::<usize>() {
        Ok(value) => Ok(value.max(1)),
        Err(_) => Err(format!("invalid --jobs value: {jobs:?} (use an integer or 'auto')")),
    }
}

/// Environment variable helper: first set variable wins.
pub fn env_first(names: &[&str]) -> Option<String> {
    for name in names {
        if let Ok(value) = std::env::var(name) {
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_resolve() {
        assert_eq!(resolve_profile("fast", None), ("native".into(), "1".into(), false));
        assert_eq!(resolve_profile("release", None), ("native".into(), "2".into(), false));
        assert_eq!(resolve_profile("debug", None), ("native".into(), "0".into(), true));
        assert_eq!(
            resolve_profile("portable", None),
            ("restricted".into(), "3".into(), false)
        );
        assert_eq!(resolve_profile("native", None), ("native".into(), "3".into(), false));
    }

    #[test]
    fn explicit_optimization_wins() {
        assert_eq!(resolve_profile("fast", Some("3")), ("native".into(), "3".into(), false));
    }

    #[test]
    fn jobs_resolve_and_clamp() {
        assert!(resolve_jobs("auto").unwrap() >= 1);
        assert!(resolve_jobs("auto").unwrap() <= 8);
        assert_eq!(resolve_jobs("4").unwrap(), 4);
        assert_eq!(resolve_jobs("0").unwrap(), 1);
        assert!(resolve_jobs("lots").is_err());
    }
}
