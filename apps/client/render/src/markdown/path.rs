//! File paths in replies: which inline code spans and link targets name a file or folder on the
//! host, and the line they point at.

/// A path as written in a reply, with the 1-based line from a `:12`, `:12:3`, `:12-20` or `#L12`
/// suffix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilePath {
    pub path: String,
    pub line: Option<u32>,
}

/// Extensions that mark a bare name (`files.rs`, no folder) as a file. Without a folder a dotted
/// word is as likely a method or a domain, so only well-known ones count.
const BARE_EXT: &[&str] = &[
    "astro", "bash", "bat", "c", "cc", "cfg", "conf", "cpp", "cs", "css", "csv", "cts", "dart",
    "diff", "gif", "go", "gradle", "h", "hpp", "htm", "html", "ini", "java", "jpeg", "jpg", "js",
    "json", "jsonc", "jsonl", "jsx", "kt", "kts", "lock", "log", "lua", "m", "md", "mdx", "mjs",
    "mm", "mts", "patch", "pdf", "php", "plist", "png", "proto", "ps1", "py", "rb", "rs", "scss",
    "sh", "sql", "svelte", "svg", "swift", "toml", "ts", "tsx", "txt", "vue", "webp", "xml",
    "yaml", "yml", "zig", "zsh",
];

fn digits(s: &str) -> Option<u32> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
        .filter(|n| *n > 0)
}

/// `12`, `12-20`, `L12`, `L12-L20`: the first line.
fn line_of(s: &str) -> Option<u32> {
    let one = |s: &str| digits(s.strip_prefix('L').unwrap_or(s));
    match s.split_once('-') {
        Some((a, b)) => one(b).and(one(a)),
        None => one(s),
    }
}

fn split_line(s: &str) -> (&str, Option<u32>) {
    if let Some((p, frag)) = s.rsplit_once('#') {
        if let Some(n) = frag.starts_with('L').then(|| line_of(frag)).flatten() {
            return (p, Some(n));
        }
    }
    let Some((p, last)) = s.rsplit_once(':') else {
        return (s, None);
    };
    let Some(n) = line_of(last) else {
        return (s, None);
    };
    // `file:12:3` is line 12, column 3.
    if let Some((p2, line)) = p.rsplit_once(':') {
        if let Some(l) = digits(line) {
            return (p2, Some(l));
        }
    }
    (p, Some(n))
}

fn extension(name: &str) -> Option<&str> {
    let (stem, ext) = name.rsplit_once('.')?;
    let ok = !ext.is_empty()
        && ext.len() <= 10
        && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        && ext.bytes().any(|b| b.is_ascii_alphabetic());
    // `.env` style dotfiles have an empty stem and still count.
    (ok && !stem.ends_with('.')).then_some(ext)
}

/// Reads `s` as a file or folder path, or `None` when it looks like something else (a command, a
/// URL, a branch, a slash command, a glob).
pub fn file_path(s: &str) -> Option<FilePath> {
    let s = s.trim();
    if s.is_empty() || s.len() > 1024 || s.contains("://") || s.starts_with("//") {
        return None;
    }
    if s.chars()
        .any(|c| c.is_whitespace() || c.is_control() || "*?<>|\"'`{}$=;,!&".contains(c))
    {
        return None;
    }
    let (path, line) = split_line(s);
    let b = path.as_bytes();
    let drive = b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'/' || b[2] == b'\\');
    let rest = if drive { &path[3..] } else { path };
    if rest.contains(':') || (!drive && path.contains('\\')) {
        return None;
    }
    let seps: &[char] = if drive { &['/', '\\'] } else { &['/'] };
    let folder = path.ends_with(seps);
    let name = path.trim_end_matches(seps).rsplit(seps).next()?;
    let ext = extension(name);
    let parts = rest.split(seps).filter(|p| !p.is_empty()).count();
    let ok = if drive || path.starts_with("~/") {
        parts > 0
    } else if path.starts_with('/') {
        // One bare segment (`/compact`) is a slash command, not a folder.
        parts > 1 || (parts == 1 && (folder || ext.is_some()))
    } else if path.starts_with("./") || path.starts_with("../") {
        parts > 1 || folder
    } else if parts > 1 {
        // `origin/main` and `and/or` are not paths; `src/main.rs` and `src/ui/` are.
        folder || ext.is_some() || line.is_some()
    } else {
        (folder && parts == 1)
            || ext.is_some_and(|e| BARE_EXT.contains(&e.to_ascii_lowercase().as_str()))
    };
    ok.then(|| FilePath {
        path: path.to_owned(),
        line,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> Option<(String, Option<u32>)> {
        file_path(s).map(|p| (p.path, p.line))
    }

    #[test]
    fn reads_paths() {
        for p in [
            "/tmp/procshot/",
            "/tmp/",
            "/etc/hosts",
            "~/projects",
            "./scripts/run",
            "../other/",
            "src/main.rs",
            "apps/client/ui/",
            "files.rs",
            "README.md",
            "a/.env",
            "C:/Users/x",
            "C:\\Users\\x\\a.txt",
        ] {
            assert_eq!(at(p), Some((p.to_owned(), None)), "{p}");
        }
    }

    #[test]
    fn reads_lines() {
        for s in [
            "a/b.rs:12",
            "a/b.rs:12:3",
            "a/b.rs:12-20",
            "a/b.rs#L12",
            "a/b.rs#L12-L20",
        ] {
            assert_eq!(at(s), Some(("a/b.rs".into(), Some(12))), "{s}");
        }
        assert_eq!(at("files.rs:7"), Some(("files.rs".into(), Some(7))));
        assert_eq!(at("C:/a/b.rs:7"), Some(("C:/a/b.rs".into(), Some(7))));
    }

    #[test]
    fn leaves_other_code_alone() {
        for s in [
            "",
            "/",
            "/compact",
            "//",
            "npm run build",
            "https://frogg.app/a.html",
            "localhost:6767",
            "127.0.0.1:80",
            "origin/main",
            "and/or",
            "self.tabs",
            "example.com",
            "1.8.0",
            "src/**/*.rs",
            "a::b",
            "std/fs::read",
            "$HOME/x.txt",
            "foo()",
            "--flag=a/b.rs",
            "..",
            "...",
        ] {
            assert_eq!(at(s), None, "{s}");
        }
    }
}
