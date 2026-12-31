//! What the daemon does to its own environment, once, before the runtime starts any thread.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::sync::OnceLock;

use crate::branding::ENV_PREFIX;

const INTERNAL: &str = "FROGG_";
/// This daemon's own switches. `standalone.rs` sets them, and a restart in place inherits them.
const SWITCHES: &str = "FROGG_RS_";

static IGNORED: OnceLock<Vec<String>> = OnceLock::new();

/// The marker of a branded build's variables; None for the stock brand, whose names are the
/// internal ones.
fn brand_marker(prefix: &str) -> Option<String> {
    let prefix = prefix.trim_end_matches('_');
    (!prefix.is_empty() && prefix != "FROGG").then(|| format!("{prefix}_"))
}

/// Whether `key` is an internal name that a branded build owns.
fn is_internal(key: &str, marker: &str) -> bool {
    // Dropping this one would start a guest's daemon without its restrictions.
    key.starts_with(INTERNAL)
        && !key.starts_with(marker)
        && !key.starts_with(SWITCHES)
        && key != crate::guest_daemon::CONFIG_ENV
}

/// `normalizeBrandEnvironment`: the names to drop, and what the build's own `<PREFIX>_*`
/// variables set under their internal `FROGG_*` names. An inherited `FROGG_*` value belongs to
/// another install on the machine.
fn normalized(prefix: &str, keys: &[String]) -> (Vec<String>, Vec<(String, String)>) {
    let Some(marker) = brand_marker(prefix) else {
        return Default::default();
    };
    let internal = keys.iter().filter(|k| is_internal(k, &marker));
    let branded = keys.iter().filter_map(|k| {
        let suffix = k.strip_prefix(&marker).filter(|s| !s.is_empty())?;
        Some((k.clone(), format!("{INTERNAL}{suffix}")))
    });
    (internal.cloned().collect(), branded.collect())
}

fn keys() -> Vec<String> {
    std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .collect()
}

/// Call first thing in `main`, while the process has one thread.
pub fn prepare() {
    let (dropped, mapped) = normalized(ENV_PREFIX, &keys());
    for key in &dropped {
        std::env::remove_var(key);
    }
    for (from, to) in &mapped {
        if let Some(value) = std::env::var_os(from) {
            std::env::set_var(to, value);
        }
    }
    let ignored = dropped
        .into_iter()
        .filter(|key| !mapped.iter().any(|(_, to)| to == key));
    let _ = IGNORED.set(ignored.collect());
    if let Some(path) = std::env::var_os("PATH") {
        let home = crate::agents::user_home();
        std::env::set_var("PATH", with_native_bin_dirs(&path, Path::new(&home)));
    }
}

/// `addNativeBinDirsToPath`: vendor installers put provider CLIs in folders of the user that a
/// service's PATH often lacks. They go last, and also when they do not exist yet: an install
/// that creates one is then found without changing the environment of a running daemon.
fn with_native_bin_dirs(path: &OsStr, home: &Path) -> OsString {
    let mut dirs: Vec<_> = std::env::split_paths(path).collect();
    for rel in crate::agents::provider_rpc::native_bin_dirs() {
        let dir = home.join(rel);
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).unwrap_or_else(|_| path.to_owned())
}

/// Names the last [`prepare`] dropped, for the log once there is one.
pub fn log_ignored() {
    if let Some(keys) = IGNORED.get().filter(|keys| !keys.is_empty()) {
        tracing::info!(
            ?keys,
            "ignored variables of another install; this one reads {ENV_PREFIX}_*"
        );
    }
}

/// `withoutInternalBrandEnv`: the internal names a program the daemon starts must not inherit.
/// The stock CLI run by an agent would read this install's home from them. The `<PREFIX>_*`
/// originals stay.
pub fn private_keys() -> Vec<String> {
    let Some(marker) = brand_marker(ENV_PREFIX) else {
        return Vec::new();
    };
    let mut keys = keys();
    keys.retain(|k| is_internal(k, &marker));
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn a_branded_build_reads_its_own_names_only() {
        let (dropped, mapped) = normalized(
            "ACME",
            &keys(&[
                "ACME_HOSTNAMES",
                "FROGG_HOME",
                "FROGG_RS_NATIVE_AGENTS",
                "PATH",
            ]),
        );
        assert_eq!(dropped, ["FROGG_HOME"]);
        assert_eq!(
            mapped,
            [("ACME_HOSTNAMES".to_string(), "FROGG_HOSTNAMES".to_string())]
        );
        // A prefix that itself starts with the internal one (Frogg Next).
        let (dropped, mapped) = normalized(
            "FROGG_NEXT",
            &keys(&[
                "FROGG_NEXT_HOSTNAMES",
                "FROGG_HOSTNAMES",
                "FROGG_RS_NO_WORKER",
            ]),
        );
        assert_eq!(dropped, ["FROGG_HOSTNAMES"]);
        assert_eq!(mapped[0].1, "FROGG_HOSTNAMES");
        assert_eq!(mapped.len(), 1);
    }

    #[test]
    fn provider_folders_of_the_user_are_on_path_once_and_last() {
        let home = std::env::temp_dir().join("native-bin-home");
        let own = std::env::join_paths([home.join(".local/bin"), "/usr/bin".into()]).unwrap();
        let path = with_native_bin_dirs(&own, &home);
        let dirs: Vec<_> = std::env::split_paths(&path).collect();
        assert_eq!(
            dirs,
            [
                home.join(".local/bin"),
                "/usr/bin".into(),
                home.join(".opencode/bin")
            ]
        );
        assert_eq!(with_native_bin_dirs(&path, &home), path);
    }

    #[test]
    fn the_stock_brand_changes_nothing() {
        for prefix in ["FROGG", "FROGG_", ""] {
            let (dropped, mapped) = normalized(prefix, &keys(&["FROGG_HOME", "FROGG_LISTEN"]));
            assert!(dropped.is_empty() && mapped.is_empty(), "{prefix}");
        }
    }
}
