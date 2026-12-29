//! Which Playwright a browser client needs. Its version and the server's have to match, so the
//! worker brings several: `runtime/node_modules/playwright-core-<major.minor>`, one server each.
use std::path::{Path, PathBuf};

/// The one version of workers that don't tell.
pub const FIRST: &str = "1.63";
const PREFIX: &str = "playwright-core-";
/// A client that sends more before the end of its request's head isn't Playwright.
pub const MAX_HEAD: usize = 16 * 1024;

/// `1.66` of `1.66.1`.
fn short(version: &str) -> Option<String> {
    let mut parts = version.split('.');
    let mut number = || {
        let p = parts.next()?;
        let ok = (1..=4).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit());
        ok.then_some(p)
    };
    Some(format!("{}.{}", number()?, number()?))
}

/// What this runtime folder has, oldest first.
pub fn versions(runtime: &Path) -> Vec<(String, PathBuf)> {
    let modules = runtime.join("node_modules");
    let mut all: Vec<_> = std::fs::read_dir(&modules)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let version = short(name.strip_prefix(PREFIX)?)?;
            Some((version, e.path()))
        })
        .collect();
    let plain = modules.join("playwright-core");
    if plain.is_dir() && all.iter().all(|(v, _)| v != FIRST) {
        all.push((FIRST.into(), plain));
    }
    let number = |v: &str| -> Vec<u32> { v.split('.').filter_map(|p| p.parse().ok()).collect() };
    all.sort_by_key(|(v, _)| number(v));
    all
}

/// Whether `head` holds all of a request's head.
pub fn whole(head: &[u8]) -> bool {
    head.windows(4).any(|w| w == b"\r\n\r\n")
}

/// The version the client says it has: `User-Agent: Playwright/1.66.1 (...)`.
pub fn asked(head: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(head);
    text.split("\r\n")
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
        .and_then(|(_, v)| short(v.trim().strip_prefix("Playwright/")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_clients_version() {
        let head = |ua: &str| format!("GET / HTTP/1.1\r\n{ua}\r\nHost: x\r\n\r\n").into_bytes();
        let is = |ua: &str, v: Option<&str>| assert_eq!(asked(&head(ua)).as_deref(), v, "{ua}");
        is(
            "User-Agent: Playwright/1.66.1 (x64; ubuntu 24.04) node/22.23",
            Some("1.66"),
        );
        is("user-agent: Playwright/1.63.0-beta", Some("1.63"));
        is("User-Agent: curl/8", None);
        is("User-Agent: Playwright/1.../../x", None);
        is("User-Agent: Playwright/1", None);
        is("X: Playwright/1.66.1", None);
        assert!(whole(&head("a: b")) && !whole(b"GET / HTTP/1.1\r\n"));
    }

    #[test]
    fn finds_all_versions_and_the_old_layout() {
        let d = tempfile::tempdir().unwrap();
        let names = || {
            versions(d.path())
                .into_iter()
                .map(|(v, _)| v)
                .collect::<Vec<_>>()
        };
        let add = |n: &str| std::fs::create_dir_all(d.path().join("node_modules").join(n)).unwrap();
        assert!(names().is_empty());
        add("playwright-core");
        assert_eq!(names(), ["1.63"]);
        add("playwright-core-1.100");
        add("playwright-core-1.66");
        add("playwright-core-x");
        assert_eq!(names(), ["1.63", "1.66", "1.100"]);
        add("playwright-core-1.63");
        assert_eq!(names(), ["1.63", "1.66", "1.100"]);
        assert!(versions(d.path())[0].1.ends_with("playwright-core-1.63"));
    }
}
