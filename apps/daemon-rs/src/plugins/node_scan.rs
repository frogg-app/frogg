//! Finds plugins the embedded engine would start but fail later: the engine has none of the web
//! and Node globals (`fetch`, `URL`, `Buffer`, `process`, ...), and a use inside an RPC handler
//! only throws when it is called. The service scans the modules `entry.daemon` reaches and hands
//! such a plugin to the Node host, where these exist, as they did when plugins ran in Node.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

/// Globals of the Node host that `engine/prelude.js` and QuickJS do not provide.
const NODE_ONLY: [&str; 38] = [
    "fetch",
    "Headers",
    "Request",
    "Response",
    "FormData",
    "Blob",
    "File",
    "WebSocket",
    "EventSource",
    "URL",
    "URLSearchParams",
    "URLPattern",
    "TextEncoder",
    "TextDecoder",
    "TextEncoderStream",
    "TextDecoderStream",
    "ReadableStream",
    "WritableStream",
    "TransformStream",
    "CompressionStream",
    "DecompressionStream",
    "Buffer",
    "process",
    "global",
    "setImmediate",
    "clearImmediate",
    "performance",
    "navigator",
    "Intl",
    "WebAssembly",
    "Event",
    "EventTarget",
    "CustomEvent",
    "DOMException",
    "MessageChannel",
    "MessagePort",
    "BroadcastChannel",
    "SharedArrayBuffer",
];

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    /// A number, regex or template text: a value that is never a name.
    Value,
    Punct(char),
}

fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Whether a `/` after `last` starts a regex rather than a division.
fn regex_after(last: Option<&Tok>) -> bool {
    match last {
        None => true,
        Some(Tok::Ident(w)) => matches!(
            w.as_str(),
            "return"
                | "typeof"
                | "case"
                | "in"
                | "of"
                | "do"
                | "else"
                | "void"
                | "delete"
                | "throw"
                | "new"
                | "instanceof"
                | "await"
                | "yield"
        ),
        Some(Tok::Punct(c)) => !matches!(c, ')' | ']' | '}'),
        Some(_) => false,
    }
}

/// Splits JavaScript into tokens, without comments. Template expressions are kept as code.
fn tokens(src: &str) -> Vec<Tok> {
    let c: Vec<char> = src.chars().collect();
    let mut out: Vec<Tok> = Vec::new();
    // Open braces: true for a template's `${`, whose `}` goes back to its text.
    let mut braces: Vec<bool> = Vec::new();
    let mut i = 0;
    let mut in_template = false;
    while i < c.len() {
        if in_template {
            match c[i] {
                '\\' => i += 2,
                '`' => {
                    in_template = false;
                    out.push(Tok::Value);
                    i += 1;
                }
                '$' if c.get(i + 1) == Some(&'{') => {
                    in_template = false;
                    braces.push(true);
                    out.push(Tok::Punct('('));
                    i += 2;
                }
                _ => i += 1,
            }
            continue;
        }
        let ch = c[i];
        let next = c.get(i + 1).copied();
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '/' && next == Some('/') {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if ch == '/' && next == Some('*') {
            i += 2;
            while i < c.len() && !(c[i] == '*' && c.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
        } else if ch == '"' || ch == '\'' {
            let mut text = String::new();
            i += 1;
            while i < c.len() && c[i] != ch && c[i] != '\n' {
                if c[i] == '\\' {
                    i += 1;
                }
                if let Some(x) = c.get(i) {
                    text.push(*x);
                }
                i += 1;
            }
            i += 1;
            out.push(Tok::Str(text));
        } else if ch == '`' {
            in_template = true;
            i += 1;
        } else if ch == '/' && regex_after(out.last()) {
            let mut class = false;
            i += 1;
            while i < c.len() && c[i] != '\n' && (class || c[i] != '/') {
                match c[i] {
                    '\\' => i += 1,
                    '[' => class = true,
                    ']' => class = false,
                    _ => {}
                }
                i += 1;
            }
            i += 1;
            while i < c.len() && ident_char(c[i]) {
                i += 1;
            }
            out.push(Tok::Value);
        } else if ch.is_ascii_digit() {
            while i < c.len() && (ident_char(c[i]) || c[i] == '.') {
                i += 1;
            }
            out.push(Tok::Value);
        } else if ident_char(ch) {
            let start = i;
            while i < c.len() && ident_char(c[i]) {
                i += 1;
            }
            out.push(Tok::Ident(c[start..i].iter().collect()));
        } else if ch == '.' && next == Some('.') && c.get(i + 2) == Some(&'.') {
            // A spread: what follows is a use, not a member.
            out.push(Tok::Punct(','));
            i += 3;
        } else {
            if ch == '{' {
                braces.push(false);
            } else if ch == '}' && braces.pop() == Some(true) {
                in_template = true;
                out.push(Tok::Punct(')'));
                i += 1;
                continue;
            }
            out.push(Tok::Punct(ch));
            i += 1;
        }
    }
    out
}

fn is(t: Option<&Tok>, p: char) -> bool {
    matches!(t, Some(Tok::Punct(c)) if *c == p)
}

fn word<'a>(t: Option<&'a Tok>) -> &'a str {
    match t {
        Some(Tok::Ident(w)) => w,
        _ => "",
    }
}

/// `name(...) {`: a method called like a global, not a call of it.
fn is_method(toks: &[Tok], at: usize) -> bool {
    if !is(toks.get(at + 1), '(') {
        return false;
    }
    let mut depth = 0usize;
    for (i, t) in toks.iter().enumerate().skip(at + 1) {
        match t {
            Tok::Punct('(') => depth += 1,
            Tok::Punct(')') => {
                depth -= 1;
                if depth == 0 {
                    return is(toks.get(i + 1), '{');
                }
            }
            _ => {}
        }
    }
    false
}

/// Names the module declares or imports at its top level, which hide the globals.
fn declared(toks: &[Tok]) -> HashSet<&str> {
    let mut out = HashSet::new();
    let mut depth = 0i32;
    let mut import = false;
    for (i, t) in toks.iter().enumerate() {
        match t {
            Tok::Punct('{' | '(' | '[') => depth += 1,
            Tok::Punct('}' | ')' | ']') => depth -= 1,
            Tok::Punct(';') | Tok::Str(_) => import = false,
            Tok::Ident(w) if w == "import" => {
                import = !is(toks.get(i + 1), '(') && !is(toks.get(i + 1), '.');
            }
            Tok::Ident(w) if import && word(toks.get(i + 1)) != "as" => {
                out.insert(w.as_str());
            }
            Tok::Ident(w)
                if depth == 0
                    && matches!(
                        word(i.checked_sub(1).and_then(|p| toks.get(p))),
                        "const" | "let" | "var" | "function" | "class"
                    ) =>
            {
                out.insert(w.as_str());
            }
            _ => {}
        }
    }
    out
}

/// The first Node-only thing the module uses, and the relative modules it imports.
fn scan(src: &str) -> (Option<String>, Vec<String>) {
    let toks = tokens(src);
    let hidden = declared(&toks);
    let mut found = None;
    let mut imports = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        let before = i.checked_sub(1).and_then(|p| toks.get(p));
        match t {
            Tok::Str(spec) => {
                let call = is(before, '(')
                    && i >= 2
                    && word(toks.get(i - 2)) == "import"
                    && !(i >= 3 && is(toks.get(i - 3), '.'));
                if !call && !matches!(word(before), "from" | "import") {
                    continue;
                }
                if spec.starts_with("./") || spec.starts_with("../") {
                    imports.push(spec.clone());
                } else if call && found.is_none() && !spec.starts_with('/') {
                    // A static one fails to load, which the engine reports itself.
                    found = Some(format!("import(\"{spec}\")"));
                }
            }
            Tok::Ident(name) if found.is_none() => {
                let member = is(before, '.');
                let of_global = member && i >= 2 && word(toks.get(i - 2)) == "globalThis";
                if member && !of_global {
                    continue;
                }
                let after = toks.get(i + 1);
                let method = || word(toks.get(i + 2));
                // Partly there: `crypto.randomUUID`, `new AbortController().signal`.
                let missing = match name.as_str() {
                    "crypto" => is(after, '.') && method() != "randomUUID",
                    "AbortSignal" => {
                        is(after, '.') && matches!(method(), "timeout" | "any" | "abort")
                    }
                    n => NODE_ONLY.contains(&n),
                };
                if !missing || (!of_global && hidden.contains(name.as_str())) {
                    continue;
                }
                // An object key, a method, a declaration or a bare `typeof` is not a use.
                let key = is(after, ':') && (is(before, '{') || is(before, ','));
                let declares = matches!(
                    word(before),
                    "const" | "let" | "var" | "function" | "class" | "typeof"
                );
                if !key && !declares && !(!of_global && is_method(&toks, i)) {
                    found = Some(name.clone());
                }
            }
            _ => {}
        }
    }
    (found, imports)
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Why the daemon entry of the plugin in `root` needs Node, or None when the engine can run it.
/// Only the modules the entry reaches count: a client bundle or a build script may use anything.
pub fn needs_node(root: &Path, entry: &str) -> Option<String> {
    let root = normalize(root);
    let mut queue = vec![normalize(&root.join(entry))];
    let mut seen = HashSet::new();
    while let Some(file) = queue.pop() {
        if !file.starts_with(&root) || !seen.insert(file.clone()) {
            continue;
        }
        // Unreadable: the engine reports it.
        let Ok(src) = std::fs::read_to_string(&file) else {
            continue;
        };
        let (found, imports) = scan(&src);
        if let Some(what) = found {
            return Some(format!("it uses {what}"));
        }
        for spec in imports {
            let mut path = normalize(&file.parent().unwrap_or(&root).join(spec));
            // As the engine resolves it.
            if path.extension().is_none() && !path.exists() {
                path.set_extension("js");
            }
            queue.push(path);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uses(src: &str) -> Option<String> {
        scan(src).0
    }

    #[test]
    fn finds_globals_the_engine_lacks() {
        for (src, what) in [
            (
                "ctx.rpc.handle('a', async () => (await fetch(u)).json())",
                "fetch",
            ),
            ("const h = `x ${new URL(a).host} y`", "URL"),
            ("const n = Buffer.from('a')", "Buffer"),
            (
                "if (typeof process !== 'undefined') x = process.env.A",
                "process",
            ),
            ("const f = globalThis.fetch", "fetch"),
            ("const f = opts.f ?? fetch;", "fetch"),
            ("const f = ok ? fetch : other;", "fetch"),
            ("go(...[1], ...process.argv)", "process"),
            ("const a = b / 2; new TextEncoder() / 1", "TextEncoder"),
            ("crypto.getRandomValues(x)", "crypto"),
            ("AbortSignal.timeout(5)", "AbortSignal"),
            ("function a() { const fetch = 1 }\nfetch(u)", "fetch"),
            ("const m = await import('node:fs')", "import(\"node:fs\")"),
        ] {
            assert_eq!(uses(src).as_deref(), Some(what), "{src}");
        }
    }

    #[test]
    fn leaves_plugins_the_engine_can_run() {
        for src in [
            "// fetch(url)\n/* process.env */ log('fetch URL Buffer')",
            "const s = `process ${a} fetch`; const r = /[/]fetch(process)/g;",
            "ctx.http.fetch(u); a.process.b()",
            "x({ fetch: 1, URL: 2 }); class A { async fetch(u) { return u } }",
            "function fetch(u) { return u }\nfetch(1)",
            "import { fetch, x as URL } from './http.js';\nfetch(new URL(1))",
            "const has = typeof process === 'undefined'",
            "crypto.randomUUID(); new AbortController().signal; setTimeout(f, 1)",
        ] {
            assert_eq!(uses(src), None, "{src}");
        }
    }

    #[test]
    fn follows_the_entry_only() {
        let root = std::env::temp_dir().join(format!("frogg-pscan-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("lib")).unwrap();
        let write = |rel: &str, src: &str| std::fs::write(root.join(rel), src).unwrap();
        write("client.js", "fetch('x')");
        write(
            "daemon.js",
            "import { a } from './lib/a';\nexport * from \"./lib/b.js\";",
        );
        write("lib/a.js", "import '../daemon.js'; export const a = 1;");
        write("lib/b.js", "export const b = 1;");
        assert_eq!(needs_node(&root, "daemon.js"), None);
        write("lib/b.js", "export const b = () => fetch('x');");
        assert_eq!(
            needs_node(&root, "./daemon.js").as_deref(),
            Some("it uses fetch")
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
