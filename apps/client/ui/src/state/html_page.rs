//! An HTML file as one self-contained document for the Files tool's View tab: linked pictures,
//! styles, fonts and media from the file's own folder tree are read through the daemon (so it
//! works over any connection) and written into the page.
//!
//! The page is untrusted. What contains it is the frame, not this rewrite: the viewer puts the
//! result in `<iframe sandbox="allow-popups …" srcdoc>` with neither `allow-scripts` nor
//! `allow-same-origin`, and [`CSP`] keeps it from loading anything but embedded data and https
//! pictures. Scripts stay off on purpose: a `srcdoc` or `data:` frame inherits the app's CSP, and
//! on Android Tauri's bridge is injected into every frame that runs scripts.

use std::collections::HashMap;

use base64::Engine;

/// Largest linked file embedded, all of them together, and how many.
pub const MAX_ASSET_BYTES: u64 = 10_000_000;
pub const MAX_TOTAL_BYTES: usize = 48_000_000;
pub const MAX_ASSETS: usize = 400;
/// How deep stylesheets may import each other.
const MAX_CSS_DEPTH: usize = 5;

pub const CSP: &str = "default-src 'none'; img-src data: https:; media-src data:; font-src data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'";

/// How the viewer can show a file besides its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewKind {
    Html,
    Markdown,
    Svg,
}

pub(crate) fn ext_of(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// The View a file has, if any.
pub fn view_kind(path: &str) -> Option<ViewKind> {
    match ext_of(path).as_str() {
        "html" | "htm" | "xhtml" => Some(ViewKind::Html),
        "md" | "markdown" | "mdx" => Some(ViewKind::Markdown),
        "svg" => Some(ViewKind::Svg),
        _ => None,
    }
}

/// The tab a file opens on: View when it has one, unless a line was asked for.
pub fn default_mode(path: &str, at_line: bool) -> &'static str {
    if view_kind(path).is_some() && !at_line {
        "view"
    } else {
        "source"
    }
}

/// The type of a file a page may embed. Anything else (keys, configs, code) is refused.
fn asset_mime(path: &str) -> Option<&'static str> {
    Some(match ext_of(path).as_str() {
        "png" | "apng" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        "css" => "text/css",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "ogv" => "video/ogg",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "vtt" => "text/vtt",
        _ => return None,
    })
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%')
            .then(|| b.get(i + 1..i + 3))
            .flatten()
            .filter(|h| h.iter().all(u8::is_ascii_hexdigit))
            .and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match hex {
            Some(c) => {
                out.push(c);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn segments(dir: &str) -> Vec<&str> {
    dir.split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect()
}

/// `path` joined to `dir` with `.` and `..` worked out; `None` when it climbs past the top.
pub fn join(dir: &str, path: &str) -> Option<String> {
    let mut out = segments(dir);
    for s in segments(path) {
        if s == ".." {
            out.pop()?;
        } else {
            out.push(s);
        }
    }
    Some(out.join("/"))
}

/// A link written in a file in `dir`, as a path from the Files root. Only files inside `top` (the
/// page's folder) with an embeddable type and no hidden part count; the daemon then applies its
/// own file access rules, symlinks included.
fn resolve_asset(top: &str, dir: &str, href: &str) -> Option<String> {
    let path = percent_decode(href.split(['?', '#']).next()?)?;
    // Backslashes and colons mean something else on a Windows host.
    if path.starts_with('/') || path.contains(['\\', ':', '\0']) {
        return None;
    }
    let full = join(dir, &path)?;
    let (top, parts) = (segments(top), segments(&full));
    let inside = parts.len() > top.len() && parts[..top.len()] == top[..];
    let hidden = parts.iter().skip(top.len()).any(|s| s.starts_with('.'));
    (inside && !hidden && asset_mime(&full).is_some()).then_some(full)
}

/// Whether a link is to a file beside the page, not a URL or an anchor.
fn is_local(href: &str) -> bool {
    if href.is_empty() || href.starts_with('#') || href.starts_with("//") {
        return false;
    }
    let scheme = href.split(['/', '?', '#']).next().unwrap_or("");
    !scheme.contains(':')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum As {
    /// A `data:` URL.
    Url,
    /// The stylesheet's text.
    Css,
}

#[derive(Debug, Clone, PartialEq)]
enum Piece {
    Text(String),
    Asset {
        /// As written, to name what is missing.
        href: String,
        /// From the Files root; `None` when the page may not have it.
        path: Option<String>,
        /// `#…` of the link.
        frag: String,
        kind: As,
    },
}

/// Text with holes for linked files.
#[derive(Debug, Default, PartialEq)]
struct Pieces(Vec<Piece>);

impl Pieces {
    fn text(&mut self, s: &str) {
        match self.0.last_mut() {
            Some(Piece::Text(t)) => t.push_str(s),
            _ => self.0.push(Piece::Text(s.to_owned())),
        }
    }

    fn asset(&mut self, top: &str, dir: &str, href: &str, kind: As) {
        let path =
            resolve_asset(top, dir, href).filter(|p| (ext_of(p) == "css") == (kind == As::Css));
        self.0.push(Piece::Asset {
            href: href.to_owned(),
            path,
            frag: href
                .find('#')
                .map(|i| href[i..].to_owned())
                .unwrap_or_default(),
            kind,
        });
    }

    fn paths(&self) -> impl Iterator<Item = &String> {
        self.0.iter().filter_map(|p| match p {
            Piece::Asset { path, .. } => path.as_ref(),
            Piece::Text(_) => None,
        })
    }
}

fn starts_ci(s: &str, at: usize, with: &str) -> bool {
    s.as_bytes()
        .get(at..at + with.len())
        .is_some_and(|x| x.eq_ignore_ascii_case(with.as_bytes()))
}

fn find_ci(s: &str, from: usize, what: &str) -> Option<usize> {
    (from..s.len()).find(|&i| starts_ci(s, i, what))
}

/// End of the quoted string opening at `at` (past its closing quote).
fn string_end(s: &str, at: usize) -> usize {
    let b = s.as_bytes();
    let mut i = at + 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            c if c == b[at] => return i + 1,
            _ => i += 1,
        }
    }
    s.len()
}

/// The target of the `url(…)` at `at`, and the end of it.
fn css_url(s: &str, at: usize) -> (String, usize) {
    let open = at + 4;
    let rest = &s[open..];
    let lead = open + (rest.len() - rest.trim_start().len());
    let quoted = matches!(s.as_bytes().get(lead), Some(b'"' | b'\''));
    let from = if quoted { string_end(s, lead) } else { lead };
    let end = s[from.min(s.len())..]
        .find(')')
        .map_or(s.len(), |i| from + i);
    let raw = s[lead..end].trim();
    let raw = if quoted {
        raw.trim_matches(['"', '\''])
    } else {
        raw
    };
    (raw.replace('\\', ""), (end + 1).min(s.len()))
}

/// Splits a stylesheet (or `style` attribute) in `dir` at its local `url()`s and `@import`s.
fn split_css(css: &str, top: &str, dir: &str) -> Pieces {
    let mut out = Pieces::default();
    let b = css.as_bytes();
    let (mut i, mut done) = (0, 0);
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = css[i + 2..].find("*/").map_or(b.len(), |e| i + 2 + e + 2);
            }
            b'"' | b'\'' => i = string_end(css, i),
            b'@' if starts_ci(css, i, "@import") => {
                let mut at = i + 7;
                while b.get(at).is_some_and(u8::is_ascii_whitespace) {
                    at += 1;
                }
                let (href, after) = match b.get(at) {
                    Some(b'"' | b'\'') => {
                        let e = string_end(css, at);
                        (css[at..e].trim_matches(['"', '\'']).to_owned(), e)
                    }
                    _ if starts_ci(css, at, "url(") => css_url(css, at),
                    _ => (String::new(), at),
                };
                let end = css[after.min(css.len())..]
                    .find(';')
                    .map_or(css.len(), |e| after + e + 1);
                if is_local(&href) {
                    let media = css[after..end].trim_end_matches(';').trim();
                    out.text(&css[done..i]);
                    if !media.is_empty() {
                        out.text(&format!("@media {media} {{"));
                    }
                    out.asset(top, dir, &href, As::Css);
                    if !media.is_empty() {
                        out.text("}");
                    }
                    done = end;
                }
                i = end;
            }
            b'u' | b'U' if starts_ci(css, i, "url(") => {
                let (href, end) = css_url(css, i);
                if is_local(&href) {
                    out.text(&css[done..i]);
                    out.text("url(\"");
                    out.asset(top, dir, &href, As::Url);
                    out.text("\")");
                    done = end;
                }
                i = end;
            }
            _ => i += 1,
        }
    }
    out.text(&css[done.min(css.len())..]);
    out
}

fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let known = rest.find(';').filter(|e| *e < 12).and_then(|e| {
            let c = match &rest[1..e] {
                "amp" => '&',
                "quot" => '"',
                "apos" => '\'',
                "lt" => '<',
                "gt" => '>',
                n => {
                    let n = n.strip_prefix('#')?;
                    let v = match n.strip_prefix(['x', 'X']) {
                        Some(h) => u32::from_str_radix(h, 16).ok()?,
                        None => n.parse().ok()?,
                    };
                    char::from_u32(v)?
                }
            };
            Some((c, e))
        });
        match known {
            Some((c, e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
}

struct Attr {
    name: String,
    value: String,
}

/// Reads the start tag at `at` (`<` and a letter): its name, attributes and end.
fn read_tag(s: &str, at: usize) -> (String, Vec<Attr>, bool, usize) {
    let b = s.as_bytes();
    let ends = |c: u8| c.is_ascii_whitespace() || c == b'/' || c == b'>';
    let mut i = at + 1;
    while i < b.len() && !ends(b[i]) {
        i += 1;
    }
    let name = s[at + 1..i].to_ascii_lowercase();
    let mut attrs: Vec<Attr> = Vec::new();
    let mut closed = false;
    while i < b.len() && b[i] != b'>' {
        if ends(b[i]) {
            closed = b[i] == b'/';
            i += 1;
            continue;
        }
        closed = false;
        let from = i;
        i += 1;
        while i < b.len() && !ends(b[i]) && b[i] != b'=' {
            i += 1;
        }
        let key = s[from..i].to_ascii_lowercase();
        let mut j = i;
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        let mut value = String::new();
        if b.get(j) == Some(&b'=') {
            j += 1;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            let (a, z, next) = match b.get(j) {
                Some(q @ (b'"' | b'\'')) => {
                    let z = s[j + 1..].find(*q as char).map_or(b.len(), |e| j + 1 + e);
                    (j + 1, z, (z + 1).min(b.len()))
                }
                _ => {
                    let mut z = j;
                    while z < b.len() && !b[z].is_ascii_whitespace() && b[z] != b'>' {
                        z += 1;
                    }
                    (j, z, z)
                }
            };
            value = unescape(&s[a..z]);
            i = next;
        }
        // The first of a repeated attribute counts, as in browsers.
        if attrs.iter().all(|a| a.name != key) {
            attrs.push(Attr { name: key, value });
        }
    }
    (name, attrs, closed, (i + 1).min(b.len()))
}

/// Where a link on the page may go: an anchor on it, or a website (in the browser). Links to
/// other files have no way out of the frame, so they lose their target.
fn link_target(href: &str) -> Option<String> {
    let href = href.trim();
    if href.starts_with('#') {
        // A bare `#x` would resolve against the app's URL and load the app into the frame.
        return Some(format!("about:srcdoc{href}"));
    }
    let href = if href.starts_with("//") {
        format!("https:{href}")
    } else {
        href.to_owned()
    };
    let low = href.to_ascii_lowercase();
    // The app's own pages in the desktop and Android shells.
    let host = low
        .split_once("://")
        .map(|(_, r)| r.split(['/', '?', '#']).next().unwrap_or(""))
        .unwrap_or("");
    let own = host.contains("tauri.localhost") || host.contains("ipc.localhost");
    (["https://", "http://", "mailto:"]
        .iter()
        .any(|p| low.starts_with(p))
        && !own)
        .then_some(href)
}

/// An HTML file ready to have its linked files filled in.
#[derive(Debug)]
pub struct Page {
    top: String,
    body: Pieces,
    /// It has scripts or online stylesheets, which do not run here.
    pub limited: bool,
}

/// What reading a linked file gave: its bytes, or nothing.
pub type Assets = HashMap<String, Option<Vec<u8>>>;

impl Page {
    /// Parses the page at `path` (from the Files root).
    pub fn new(html: &str, path: &str) -> Self {
        let top = super::files::parent_of(path);
        let mut out = Pieces::default();
        let mut limited = false;
        let meta = format!("<meta http-equiv=\"Content-Security-Policy\" content=\"{CSP}\">");
        // The policy goes first, but after a doctype, or the page falls into quirks mode.
        let lead = html.trim_start_matches('\u{feff}').trim_start();
        let start = html.len() - lead.len();
        let mut i = match starts_ci(html, start, "<!doctype") {
            true => html[start..]
                .find('>')
                .map_or(html.len(), |e| start + e + 1),
            false => start,
        };
        out.text(&html[start..i]);
        out.text(&meta);
        while i < html.len() {
            let Some(lt) = html[i..].find('<').map(|n| i + n) else {
                break;
            };
            out.text(&html[i..lt]);
            i = lt;
            if html[lt..].starts_with("<!--") {
                i = html[lt + 4..]
                    .find("-->")
                    .map_or(html.len(), |e| lt + 4 + e + 3);
                out.text(&html[lt..i]);
                continue;
            }
            if !html
                .as_bytes()
                .get(lt + 1)
                .is_some_and(u8::is_ascii_alphabetic)
            {
                out.text("<");
                i += 1;
                continue;
            }
            let (name, attrs, closed, end) = read_tag(html, lt);
            i = end;
            let raw = matches!(
                name.as_str(),
                "script" | "style" | "textarea" | "title" | "xmp"
            );
            let raw_end = if raw {
                find_ci(html, end, &format!("</{name}")).unwrap_or(html.len())
            } else {
                end
            };
            if name == "script" {
                let ty = attr(&attrs, "type").unwrap_or("").to_ascii_lowercase();
                limited |= ty.is_empty() || ty == "module" || ty.contains("javascript");
                // Its end tag goes too.
                i = html[raw_end..]
                    .find('>')
                    .map_or(html.len(), |e| raw_end + e + 1);
                continue;
            }
            limited |= tag(&mut out, &top, &name, &attrs, closed);
            if raw {
                let text = &html[end..raw_end];
                if name == "style" {
                    out.0.extend(split_css(text, &top, &top).0);
                } else {
                    out.text(text);
                }
                i = raw_end;
            }
        }
        out.text(&html[i..]);
        Page {
            top,
            body: out,
            limited,
        }
    }

    /// Linked files not in `have` yet. Stylesheets link further ones, so ask again after reading.
    pub fn wanted(&self, have: &Assets) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut add = |p: &String| {
            if !have.contains_key(p) && !out.contains(p) {
                out.push(p.clone());
            }
        };
        self.body.paths().for_each(&mut add);
        for (path, bytes) in have {
            if let (true, Some(b)) = (ext_of(path) == "css", bytes) {
                self.sheet(path, b).paths().for_each(&mut add);
            }
        }
        out
    }

    fn sheet(&self, path: &str, bytes: &[u8]) -> Pieces {
        let css = String::from_utf8_lossy(bytes);
        split_css(&css, &self.top, &super::files::parent_of(path))
    }

    /// The finished document, and the links that could not be filled in.
    pub fn render(&self, have: &Assets) -> (String, Vec<String>) {
        let (mut out, mut missing) = (String::new(), Vec::new());
        self.fill(&self.body, have, 0, &mut out, &mut missing);
        (out, missing)
    }

    fn fill(
        &self,
        from: &Pieces,
        have: &Assets,
        depth: usize,
        out: &mut String,
        missing: &mut Vec<String>,
    ) {
        for p in &from.0 {
            let (href, path, frag, kind) = match p {
                Piece::Text(t) => {
                    // Text of a linked stylesheet must not end the <style> it goes in.
                    if depth > 0 {
                        out.push_str(&t.replace("</", "<\\/"));
                    } else {
                        out.push_str(t);
                    }
                    continue;
                }
                Piece::Asset {
                    href,
                    path,
                    frag,
                    kind,
                } => (href, path, frag, kind),
            };
            let bytes = path
                .as_ref()
                .and_then(|p| Some((p, have.get(p)?.as_ref()?)));
            match (bytes, kind) {
                (Some((p, b)), As::Css) if depth < MAX_CSS_DEPTH => {
                    self.fill(&self.sheet(p, b), have, depth + 1, out, missing)
                }
                (Some((p, b)), As::Url) => {
                    let mime = asset_mime(p).unwrap_or("application/octet-stream");
                    out.push_str(&format!("data:{mime};base64,"));
                    base64::engine::general_purpose::STANDARD.encode_string(b, out);
                    out.push_str(&escape(frag).replace('\\', ""));
                }
                (_, kind) => {
                    if *kind == As::Url {
                        out.push_str("data:,");
                    }
                    if !missing.contains(href) {
                        missing.push(href.clone());
                    }
                }
            }
        }
    }
}

fn attr<'a>(attrs: &'a [Attr], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|a| a.name == name)
        .map(|a| a.value.as_str())
}

/// Writes one start tag with its links worked out. Returns whether it needed something that
/// does not run here.
fn tag(out: &mut Pieces, top: &str, name: &str, attrs: &[Attr], closed: bool) -> bool {
    match name {
        "base" => return false,
        // Refreshes, policies and the like; a charset or viewport stays.
        "meta" if attr(attrs, "http-equiv").is_some() => return false,
        "link" => {
            let rel = attr(attrs, "rel").unwrap_or("").to_ascii_lowercase();
            let rels: Vec<&str> = rel.split_ascii_whitespace().collect();
            let href = attr(attrs, "href").unwrap_or("").trim();
            if !rels.contains(&"stylesheet") || rels.contains(&"alternate") {
                return false;
            }
            if !is_local(href) {
                return !href.is_empty();
            }
            out.text("<style");
            if let Some(m) = attr(attrs, "media") {
                out.text(&format!(" media=\"{}\"", escape(m)));
            }
            out.text(">");
            out.asset(top, top, href, As::Css);
            out.text("</style>");
            return false;
        }
        _ => {}
    }
    let link = matches!(name, "a" | "area");
    let embeds = matches!(
        name,
        "img" | "source" | "video" | "audio" | "input" | "track" | "image" | "feimage"
    );
    let framed = matches!(name, "iframe" | "frame" | "object" | "embed" | "portal");
    let has_src = attr(attrs, "src").is_some_and(|s| !s.trim().is_empty());
    out.text(&format!("<{name}"));
    for a in attrs {
        let v = a.value.trim();
        match a.name.as_str() {
            "href" | "xlink:href" if link => {
                if let Some(to) = link_target(v) {
                    if !to.starts_with("about:") {
                        out.text(" target=\"_blank\" rel=\"noopener noreferrer\"");
                    }
                    out.text(&format!(" {}=\"{}\"", a.name, escape(&to)));
                }
            }
            "target" | "rel" | "ping" | "download" if link => {}
            "src" | "srcdoc" | "data" if framed => {}
            // An SVG animation may not retarget a link.
            "attributename" if v.to_ascii_lowercase().ends_with("href") => {}
            "src" | "poster" | "href" | "xlink:href" if embeds && is_local(v) => {
                out.text(&format!(" {}=\"", a.name));
                out.asset(top, top, v, As::Url);
                out.text("\"");
            }
            "srcset" if embeds => {
                let first = v.split_ascii_whitespace().next().unwrap_or("");
                let first = first.trim_end_matches(',');
                if !is_local(first) {
                    out.text(&format!(" srcset=\"{}\"", escape(&a.value)));
                } else if !(name == "img" && has_src) {
                    // One size is enough: every candidate would be embedded whole.
                    out.text(" srcset=\"");
                    out.asset(top, top, first, As::Url);
                    out.text("\"");
                }
            }
            "style" if a.value.to_ascii_lowercase().contains("url(") => {
                out.text(" style=\"");
                for p in split_css(&a.value, top, top).0 {
                    match p {
                        Piece::Text(t) => out.text(&escape(&t)),
                        p => out.0.push(p),
                    }
                }
                out.text("\"");
            }
            _ => out.text(&format!(" {}=\"{}\"", a.name, escape(&a.value))),
        }
    }
    out.text(if closed { "/>" } else { ">" });
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn have(files: &[(&str, &str)]) -> Assets {
        files
            .iter()
            .map(|(p, b)| ((*p).to_owned(), Some(b.as_bytes().to_vec())))
            .collect()
    }

    fn body(html: &str, files: &[(&str, &str)]) -> (String, Vec<String>) {
        let (out, missing) = Page::new(html, "site/index.html").render(&have(files));
        let at = out.find("form-action 'none'\">").unwrap() + 20;
        (out[at..].to_owned(), missing)
    }

    #[test]
    fn viewable_files_open_on_view() {
        for p in [
            "a/index.html",
            "B.HTM",
            "README.md",
            "x.markdown",
            "logo.svg",
        ] {
            assert_eq!(default_mode(p, false), "view", "{p}");
            assert_eq!(default_mode(p, true), "source", "{p}");
        }
        for p in [
            "main.rs",
            "html",
            "a.html/notes.txt",
            "pic.png",
            "x.html.bak",
        ] {
            assert_eq!(view_kind(p), None, "{p}");
            assert_eq!(default_mode(p, false), "source", "{p}");
        }
        assert_eq!(view_kind("a.svg"), Some(ViewKind::Svg));
    }

    #[test]
    fn asset_paths() {
        let r = |href| resolve_asset("site", "site", href);
        assert_eq!(r("img/a.jpg").as_deref(), Some("site/img/a.jpg"));
        assert_eq!(r("./img/a.jpg?v=2#x").as_deref(), Some("site/img/a.jpg"));
        assert_eq!(
            r("img/my%20cat%C3%A9.png").as_deref(),
            Some("site/img/my caté.png")
        );
        assert_eq!(r("100%.png").as_deref(), Some("site/100%.png"));
        assert_eq!(r("img/../b.png").as_deref(), Some("site/b.png"));
        assert_eq!(r("../site/b.png").as_deref(), Some("site/b.png"));
        for bad in [
            "../b.png",
            "%2e%2e/b.png",
            "..%2Fb.png",
            "..%5Cb.png",
            "../../../b.png",
            "../sites/b.png",
            "/etc/b.png",
            "C:/b.png",
            ".git/b.png",
            "img/.b.png",
            ".env",
            "key.pem",
            "%ff.png",
            "",
        ] {
            assert_eq!(r(bad), None, "{bad}");
        }
        // A page at the Files root, and a stylesheet in a folder of the page.
        assert_eq!(resolve_asset(".", ".", "a.png").as_deref(), Some("a.png"));
        assert_eq!(resolve_asset(".", ".", "../a.png"), None);
        assert_eq!(
            resolve_asset("site", "site/css", "../img/a.png").as_deref(),
            Some("site/img/a.png")
        );
        assert_eq!(resolve_asset("site", "site/css", "../../a.png"), None);
    }

    #[test]
    fn embeds_pictures_and_names_missing_ones() {
        let (out, missing) = body(
            "<!doctype html><p>a < b<IMG alt='x \"y\"' src=img/a.png><img src='no.png'><img src=\"https://x.y/z.png\">",
            &[("site/img/a.png", "hi")],
        );
        assert_eq!(
            out,
            "<p>a < b<img alt=\"x &quot;y&quot;\" src=\"data:image/png;base64,aGk=\"><img src=\"data:,\"><img src=\"https://x.y/z.png\">"
        );
        assert_eq!(missing, ["no.png"]);
        let page = Page::new("<!DOCTYPE html>\n<p>", "a.html")
            .render(&Assets::new())
            .0;
        assert!(page.starts_with("<!DOCTYPE html><meta http-equiv="));
    }

    #[test]
    fn embeds_stylesheets_and_what_they_link() {
        let html = "<link rel=stylesheet href=css/a.css media=print><style>b{background:url(b.png)}</style><i style=\"background:url('b.png')\">";
        let mut files = have(&[]);
        let page = Page::new(html, "site/index.html");
        assert_eq!(page.wanted(&files), ["site/css/a.css", "site/b.png"]);
        files.extend(have(&[
            (
                "site/css/a.css",
                "@import 'c.css' screen;/* url(no.png) */p{src:url( \"../f.woff2\" )}</style>",
            ),
            ("site/b.png", "b"),
        ]));
        let mut want = page.wanted(&files);
        want.sort();
        assert_eq!(want, ["site/css/c.css", "site/f.woff2"]);
        // A stylesheet importing itself ends.
        files.extend(have(&[
            ("site/css/c.css", "@import url(c.css);q{}"),
            ("site/f.woff2", "f"),
        ]));
        assert!(page.wanted(&files).is_empty());
        let (out, _) = page.render(&files);
        assert!(out.contains("<style media=\"print\">@media screen {"));
        assert!(out.contains("url(\"data:font/woff2;base64,Zg==\")}<\\/style></style>"));
        assert!(out.contains("<style>b{background:url(\"data:image/png;base64,Yg==\")}</style>"));
        assert!(out.contains("style=\"background:url(&quot;data:image/png;base64,Yg==&quot;)\""));
    }

    #[test]
    fn scripts_go_and_links_leave_the_frame() {
        let page = Page::new("<script>if(a<b)'</p>'</script><p>", "a.html");
        assert!(page.limited);
        assert!(page
            .render(&Assets::new())
            .0
            .ends_with("form-action 'none'\"><p>"));
        assert!(!Page::new("<script type='application/ld+json'>{}</script>", "a.html").limited);
        assert!(Page::new("<link rel=stylesheet href=https://x.y/z.css>", "a.html").limited);
        let (out, _) = body(
            "<a href=#top target=_top>1</a><a href='https://x.y/?a=1&amp;b=2' target=_self>2</a><a href=b.html>3</a><a href='javascript:x()'>4</a><a href='http://tauri.localhost/'>5</a>",
            &[],
        );
        assert_eq!(
            out,
            "<a href=\"about:srcdoc#top\">1</a><a target=\"_blank\" rel=\"noopener noreferrer\" href=\"https://x.y/?a=1&amp;b=2\">2</a><a>3</a><a>4</a><a>5</a>"
        );
        let (out, _) = body(
            "<base href=/x><meta http-equiv=refresh content='0;url=//x'><meta charset=utf-8><iframe src=//x></iframe><set attributeName=href to=//x />",
            &[],
        );
        assert_eq!(
            out,
            "<meta charset=\"utf-8\"><iframe></iframe><set to=\"//x\"/>"
        );
    }

    #[test]
    fn broken_markup_does_not_panic() {
        for s in [
            "",
            "<",
            "<a",
            "<a href",
            "<a href=",
            "<a href='",
            "<!--",
            "<!doctype",
            "<style>@import",
            "<style>url(",
            "<style>url('é",
            "<style>\"\\",
            "<script",
            "</",
            "<p style='url(",
            "é<é",
            "<style>@import url(\"a.css",
            "&#x;<img src=&#99999999;.png>",
        ] {
            let _ = Page::new(s, "a.html").render(&Assets::new());
        }
        assert_eq!(join("docs", "../a.md").as_deref(), Some("a.md"));
        assert_eq!(join(".", "../a.md"), None);
    }
}
