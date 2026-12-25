//! Which versions are stable, as in `packages/protocol/src/release-version.ts`.

/// `isStableVersion`: no prerelease, or only a downstream rebuild suffix (`1.3.5-acme.2`).
pub fn is_stable_version(version: &str) -> bool {
    const CHANNELS: [&str; 10] = [
        "alpha", "beta", "rc", "pre", "preview", "next", "canary", "dev", "nightly", "snapshot",
    ];
    match version.split_once('-') {
        None => true,
        Some((_, pre)) => {
            let first = pre.split('.').next().unwrap_or("").to_ascii_lowercase();
            !CHANNELS.contains(&first.as_str())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_stable_version;

    #[test]
    fn knows_a_prerelease() {
        assert!(is_stable_version("1.3.5") && is_stable_version("1.3.5-acme.2"));
        assert!(!is_stable_version("1.8.0-next.8") && !is_stable_version("2.0.0-beta.1"));
    }
}
