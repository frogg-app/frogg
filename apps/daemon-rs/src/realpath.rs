//! Real paths without Windows' `\\?\` prefix, as Node's `realpathSync.native` gives them.
//!
//! `std::fs::canonicalize` puts that prefix on every path there. Git and cmd.exe handle it
//! badly, and it makes one folder have two names. Earlier 1.8 builds stored prefixed paths, so
//! what is read back from disk, or resolved to be compared, is made plain too.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

const PREFIX: &str = r"\\?\";
/// Longer paths need the prefix unless long paths are switched on (`MAX_PATH`, with its NUL).
const MAX_PLAIN: usize = 259;

/// The real path of something that exists.
pub fn canonicalize(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(path).map(plain)
}

/// `path` without the prefix, where it names the same thing without. Untouched except on
/// Windows.
pub fn plain(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    match path.to_str().and_then(without_prefix) {
        Some(plain) => PathBuf::from(plain),
        None => path,
    }
}

/// [`plain`] for a stored text that ends in a path: the path itself, or a project key such as
/// `host:<id>:<path>`.
pub fn plain_text(text: String) -> String {
    if !cfg!(windows) {
        return text;
    }
    match ending_plain(&text) {
        Cow::Owned(plain) => plain,
        Cow::Borrowed(_) => text,
    }
}

fn ending_plain(text: &str) -> Cow<'_, str> {
    let plain = text
        .find(PREFIX)
        .and_then(|at| Some((&text[..at], without_prefix(&text[at..])?)));
    match plain {
        Some((before, path)) => Cow::Owned(format!("{before}{path}")),
        None => Cow::Borrowed(text),
    }
}

/// The part after `\\?\` when Windows reads it the same way without: a drive path that is
/// short enough and has no name that is only taken literally behind the prefix.
fn without_prefix(path: &str) -> Option<&str> {
    let rest = path.strip_prefix(PREFIX)?;
    let bytes = rest.as_bytes();
    let drive = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && &bytes[1..3] == br":\";
    if !drive || rest.contains('/') || rest.encode_utf16().count() > MAX_PLAIN {
        return None;
    }
    let names = rest[3..].trim_end_matches('\\');
    let ordinary = |name: &str| {
        let stem = name.split('.').next().unwrap_or("").trim_end();
        let stem = stem.to_ascii_uppercase();
        let port = stem.strip_prefix("COM").or(stem.strip_prefix("LPT"));
        let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || port.is_some_and(|n| n.chars().count() == 1 && n != "0");
        !name.is_empty() && !name.ends_with(['.', ' ']) && !device
    };
    (names.is_empty() || names.split('\\').all(ordinary)).then_some(rest)
}

/// For stored fields that are a path or end in one.
pub fn stored<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    serde::Deserialize::deserialize(deserializer).map(plain_text)
}

/// [`stored`], for optional ones.
pub fn stored_opt<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let value: Option<String> = serde::Deserialize::deserialize(deserializer)?;
    Ok(value.map(plain_text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_the_prefix_only_where_it_changes_nothing() {
        for (prefixed, plain) in [
            (r"\\?\C:\Users\ada\repo", r"C:\Users\ada\repo"),
            (r"\\?\d:\", r"d:\"),
            (r"\\?\C:\a.b\.git", r"C:\a.b\.git"),
            (r"\\?\C:\console\com10", r"C:\console\com10"),
        ] {
            assert_eq!(without_prefix(prefixed), Some(plain));
        }
        let long = format!(r"\\?\C:\{}", "x".repeat(MAX_PLAIN));
        for kept in [
            r"C:\plain",
            r"\\server\share\x",
            r"\\?\UNC\server\share\x",
            r"\\?\Volume{1}\x",
            r"\\?\C:",
            r"\\?\C:\ends.",
            r"\\?\C:\ends \x",
            r"\\?\C:\nul.txt",
            r"\\?\C:\x\COM1",
            r"\\?\C:\a\\b",
            r"\\?\C:\a/b",
            long.as_str(),
            "/home/ada",
        ] {
            assert_eq!(without_prefix(kept), None, "{kept}");
        }
    }

    #[test]
    fn project_keys_end_in_a_path() {
        assert_eq!(ending_plain(r"host:s1:\\?\C:\repo"), r"host:s1:C:\repo");
        assert_eq!(ending_plain(r"\\?\C:\repo"), r"C:\repo");
        let remote = "remote:github.com/org/repo";
        assert_eq!(ending_plain(remote), remote);
    }

    #[cfg(unix)]
    #[test]
    fn other_systems_are_untouched() {
        let odd = r"\\?\C:\repo";
        assert_eq!(plain(odd.into()), PathBuf::from(odd));
        assert_eq!(plain_text(odd.into()), odd);
    }
}
