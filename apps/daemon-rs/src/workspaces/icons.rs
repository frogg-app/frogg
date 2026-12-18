//! Project icon revision, ported from `utils/project-icon.ts` and
//! `readProjectIconSnapshot` (`utils/project-custom-icon.ts`). The front builds project
//! descriptors, which carry `projectIconRevision`; Node still serves the icon bytes and
//! derives the same revision from the same files.

use base64::Engine;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const ICON_PATTERNS: &[&str] = &[
    "favicon.svg",
    "favicon.png",
    "favicon-*.svg",
    "favicon-*.png",
    "favico.svg",
    "favico.png",
    "icon.svg",
    "icon.png",
    "app-icon.svg",
    "app-icon.png",
    "apple-touch-icon.png",
    "apple-touch-icon-*.png",
    "icon-*.png",
    "android-chrome-*.png",
    "safari-pinned-tab.svg",
    "mstile-*.png",
    "logo.svg",
    "logo.png",
    "favicon.ico",
    "favico.ico",
];
const PRIORITY_DIRS: &[&str] = &["public", "static", "priv/static", "assets", "images", "img"];
const MONOREPO_DIRS: &[&str] = &["packages", "apps"];
const IGNORED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "dist",
    "build",
    ".next",
    ".nuxt",
    ".output",
    "coverage",
    ".cache",
    "vendor",
    "src",
    "lib",
    "test",
    "tests",
    "__tests__",
];
const MAX_ICON_SIZE: u64 = 32 * 1024;
const MAX_CUSTOM_BYTES: usize = 512 * 1024;
const PNG: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

pub struct Icon {
    pub data: String,
    pub mime: &'static str,
}

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u16be(b: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([b[o], b[o + 1]])
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn u32be(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// `getImageDimensions`.
fn dimensions(b: &[u8], mime: &str) -> Option<(u32, u32)> {
    match mime {
        "image/png" => (b.len() >= 24 && b[..4] == PNG[..4]).then(|| (u32be(b, 16), u32be(b, 20))),
        "image/jpeg" => {
            if b.len() < 4 || b[0] != 0xff || b[1] != 0xd8 {
                return None;
            }
            let mut o = 2usize;
            while b.len() >= 8 && o < b.len() - 8 {
                if b[o] != 0xff {
                    o += 1;
                    continue;
                }
                let marker = b[o + 1];
                if (0xc0..=0xc2).contains(&marker) {
                    return Some((u16be(b, o + 7) as u32, u16be(b, o + 5) as u32));
                }
                o += 2 + u16be(b, o + 2) as usize;
            }
            None
        }
        "image/gif" => {
            (b.len() >= 10 && &b[..3] == b"GIF").then(|| (u16le(b, 6) as u32, u16le(b, 8) as u32))
        }
        "image/webp" => {
            if b.len() < 30 || &b[..4] != b"RIFF" || &b[8..12] != b"WEBP" {
                return None;
            }
            match &b[12..16] {
                b"VP8 " => Some((
                    (u16le(b, 26) & 0x3fff) as u32,
                    (u16le(b, 28) & 0x3fff) as u32,
                )),
                b"VP8L" => {
                    let bits = u32le(b, 21);
                    Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
                }
                _ => None,
            }
        }
        "image/x-icon" | "image/svg+xml" => Some((1, 1)),
        _ => None,
    }
}

fn is_ico(b: &[u8], min_len: usize) -> bool {
    b.len() >= min_len && u16le(b, 0) == 0 && u16le(b, 2) == 1 && u16le(b, 4) > 0
}

/// `sniffMimeType` (automatic icons).
fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.len() >= 8 && b[..8] == PNG {
        Some("image/png")
    } else if b.len() >= 3 && b[..3] == [0xff, 0xd8, 0xff] {
        Some("image/jpeg")
    } else if b.len() >= 6 && &b[..3] == b"GIF" {
        Some("image/gif")
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else if is_ico(b, 6) {
        Some("image/x-icon")
    } else {
        None
    }
}

/// `detectMimeType` (custom icons).
fn detect(b: &[u8]) -> Option<&'static str> {
    if b.len() >= 8 && b[..8] == PNG {
        Some("image/png")
    } else if b.len() >= 3 && b[..3] == [0xff, 0xd8, 0xff] {
        Some("image/jpeg")
    } else if b.len() >= 6 && (&b[..6] == b"GIF87a" || &b[..6] == b"GIF89a") {
        Some("image/gif")
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else if is_ico(b, 22) {
        Some("image/x-icon")
    } else {
        None
    }
}

/// `extractIcoPngFrame`: the widest PNG frame in an ICO container.
fn ico_png_frame(b: &[u8]) -> Option<&[u8]> {
    if b.len() < 6 || u16le(b, 0) != 0 || u16le(b, 2) != 1 {
        return None;
    }
    let mut best: Option<&[u8]> = None;
    let mut best_width: i64 = -1;
    for i in 0..u16le(b, 4) as usize {
        let e = 6 + i * 16;
        if e + 16 > b.len() {
            break;
        }
        let width = if b[e] == 0 { 256 } else { b[e] as i64 };
        let size = u32le(b, e + 8) as usize;
        let offset = u32le(b, e + 12) as usize;
        if offset + size > b.len() {
            continue;
        }
        let frame = &b[offset..offset + size];
        if frame.len() >= 8 && frame[..8] == PNG && width > best_width {
            best = Some(frame);
            best_width = width;
        }
    }
    best
}

fn mime_from_ext(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("ico") => "image/x-icon",
        Some("png") => "image/png",
        Some("svg") => "image/svg+xml",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        _ => "application/octet-stream",
    }
}

fn matches(name: &str, pattern: &str) -> bool {
    match pattern.split_once('*') {
        Some((pre, post)) => {
            name.len() >= pre.len() + post.len() && name.starts_with(pre) && name.ends_with(post)
        }
        None => name == pattern,
    }
}

fn entries(dir: &Path) -> Option<Vec<String>> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    // Only matters when two files match one pattern; Node takes readdir order.
    names.sort();
    Some(names)
}

fn find_in_dir(dir: &Path) -> Option<PathBuf> {
    let names = entries(dir)?;
    ICON_PATTERNS.iter().find_map(|pattern| {
        names
            .iter()
            .filter(|n| matches(n, pattern))
            .map(|n| dir.join(n))
            .find(|p| p.is_file())
    })
}

fn search_recursive(dir: &Path, max_depth: i32, depth: i32) -> Option<PathBuf> {
    if depth > max_depth {
        return None;
    }
    if let Some(found) = find_in_dir(dir) {
        return Some(found);
    }
    entries(dir)?
        .into_iter()
        .filter(|n| !IGNORED_DIRS.contains(&n.as_str()))
        .map(|n| dir.join(n))
        .filter(|p| p.is_dir())
        .find_map(|p| search_recursive(&p, max_depth, depth + 1))
}

fn search_priority(base: &Path, depth: i32) -> Option<PathBuf> {
    PRIORITY_DIRS
        .iter()
        .map(|d| base.join(d))
        .filter(|p| p.is_dir())
        .find_map(|p| search_recursive(&p, depth, 0))
}

/// `findProjectIcon` with the default depth of 3.
fn find_project_icon(root: &Path) -> Option<PathBuf> {
    if let Some(found) = search_priority(root, 2) {
        return Some(found);
    }
    for mono in MONOREPO_DIRS {
        let Some(names) = entries(&root.join(mono)) else {
            continue;
        };
        let found = names
            .into_iter()
            .map(|n| root.join(mono).join(n))
            .filter(|p| p.is_dir())
            .find_map(|p| search_priority(&p, 2).or_else(|| find_in_dir(&p)));
        if found.is_some() {
            return found;
        }
    }
    // `findDirRecursively` at depth 0 only checks the root itself.
    find_in_dir(root)
}

/// `getProjectIcon`.
pub fn automatic(root: &Path) -> Option<Icon> {
    let path = find_project_icon(root)?;
    if std::fs::metadata(&path).ok()?.len() > MAX_ICON_SIZE {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    let mut mime = sniff(&bytes).unwrap_or_else(|| mime_from_ext(&path));
    let mut buf: &[u8] = &bytes;
    if mime == "image/x-icon" {
        if let Some(frame) = ico_png_frame(&bytes) {
            buf = frame;
            mime = "image/png";
        }
    }
    let (w, h) = dimensions(buf, mime)?;
    (w == h).then(|| Icon {
        data: base64::engine::general_purpose::STANDARD.encode(buf),
        mime,
    })
}

/// `validateIcon`, with Node's error texts.
pub fn validate_custom(bytes: &[u8]) -> Result<Icon, String> {
    if bytes.is_empty() || bytes.len() > MAX_CUSTOM_BYTES {
        return Err("Icon must be 512 KB or smaller".into());
    }
    let mime = detect(bytes).ok_or("Unsupported or invalid icon file")?;
    match dimensions(bytes, mime) {
        Some((w, h)) if w > 0 && w == h && w <= 1024 => Ok(Icon {
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
            mime,
        }),
        _ => Err("Icon must be a square image up to 1024×1024".into()),
    }
}

/// The icon a project renders with (`readProjectIconSnapshot(...).icon`).
pub fn effective(
    home: &Path,
    project_id: &str,
    root: &str,
    custom_revision: Option<&str>,
) -> Option<Icon> {
    if custom_revision.is_some() {
        return std::fs::read(custom_path(home, project_id))
            .ok()
            .and_then(|b| custom(&b));
    }
    automatic(Path::new(root))
}

/// `validateIcon` for a stored custom icon.
fn custom(bytes: &[u8]) -> Option<Icon> {
    if bytes.is_empty() || bytes.len() > MAX_CUSTOM_BYTES {
        return None;
    }
    let mime = detect(bytes)?;
    let (w, h) = dimensions(bytes, mime)?;
    (w > 0 && w == h && w <= 1024).then(|| Icon {
        data: base64::engine::general_purpose::STANDARD.encode(bytes),
        mime,
    })
}

pub fn custom_path(home: &Path, project_id: &str) -> PathBuf {
    let key = hex(&Sha256::digest(project_id.as_bytes()));
    home.join("projects")
        .join("icons")
        .join(format!("{key}.bin"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn revision_of(source: &str, icon: &Icon) -> String {
    let mut h = Sha256::new();
    h.update(icon.mime.as_bytes());
    h.update(b"\0");
    h.update(icon.data.as_bytes());
    format!("{source}:{}", hex(&h.finalize()))
}

/// `readProjectIconSnapshot(...).revision`.
pub fn revision(
    home: &Path,
    project_id: &str,
    root: &str,
    custom_revision: Option<&str>,
) -> String {
    if let Some(custom_revision) = custom_revision {
        return match std::fs::read(custom_path(home, project_id))
            .ok()
            .and_then(|b| custom(&b))
        {
            Some(icon) => revision_of("custom", &icon),
            None => format!("custom:none:{custom_revision}"),
        };
    }
    match automatic(Path::new(root)) {
        Some(icon) => revision_of("automatic", &icon),
        None => "automatic:none:v1".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut b = PNG.to_vec();
        b.extend_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R']);
        b.extend_from_slice(&w.to_be_bytes());
        b.extend_from_slice(&h.to_be_bytes());
        b
    }

    #[test]
    fn finds_priority_then_root_and_hashes() {
        let dir = crate::workspaces::testutil::temp_dir();
        assert_eq!(
            revision(&dir, "p", dir.to_str().unwrap(), None),
            "automatic:none:v1"
        );
        std::fs::write(dir.join("logo.png"), png(4, 4)).unwrap();
        let root = revision(&dir, "p", dir.to_str().unwrap(), None);
        std::fs::create_dir_all(dir.join("public")).unwrap();
        std::fs::write(dir.join("public/favicon.png"), png(8, 8)).unwrap();
        let public = revision(&dir, "p", dir.to_str().unwrap(), None);
        assert!(root.starts_with("automatic:") && public.starts_with("automatic:"));
        assert_ne!(root, public);
        // The first match wins even when it is not square (no icon), as in Node.
        std::fs::write(dir.join("public/favicon.png"), png(8, 4)).unwrap();
        assert_eq!(
            revision(&dir, "p", dir.to_str().unwrap(), None),
            "automatic:none:v1"
        );
        assert_eq!(revision(&dir, "p", "/x", Some("r1")), "custom:none:r1");
        let path = custom_path(&dir, "p");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, png(16, 16)).unwrap();
        assert!(revision(&dir, "p", "/x", Some("r1")).starts_with("custom:"));
        assert!(matches("favicon-32.png", "favicon-*.png"));
        assert!(!matches("favicon.svg", "favicon-*.svg"));
    }
}

/// `buildProjectDescriptor`.
pub fn project_descriptor(
    home: &Path,
    p: &crate::store::registry::ProjectRecord,
) -> serde_json::Value {
    use serde_json::json;
    let mut d = json!({
        "projectId": p.project_id,
        "projectDisplayName": p.custom_name.clone().unwrap_or_else(|| p.display_name.clone()),
        "projectCustomName": p.custom_name,
        "projectCustomIconRevision": p.custom_icon_revision,
        "projectIconRevision": revision(home, &p.project_id, &p.root_path, p.custom_icon_revision.as_deref()),
        "projectRootPath": p.root_path,
        "projectKind": p.kind,
    });
    if let Some(key) = &p.project_key {
        d["projectKey"] = json!(key);
    }
    if super::placement::same_path(&p.root_path, &home.join("chats").to_string_lossy()) {
        d["chats"] = json!(true);
    }
    if super::archive_bundle::parse_iso_ms(&p.created_at).is_some() {
        d["projectCreatedAt"] = json!(p.created_at);
    }
    d
}
