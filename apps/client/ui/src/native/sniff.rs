//! Picked and pasted files (ui-next `chat/sniff.ts`, `chat/pasteRules.ts`).
//!
//! Android's picker can hand back a photo as `image:1000014295` with no MIME type; without one it
//! uploads as an opaque file instead of going to the model as an image, so the magic bytes decide.
//! A paste decides whether its pictures attach or its text pastes.

use std::cell::Cell;

use super::PickedFile;

fn starts(b: &[u8], sig: &[u8]) -> bool {
    b.starts_with(sig)
}

fn ascii(b: &[u8], at: usize, s: &str) -> bool {
    b.get(at..at + s.len()) == Some(s.as_bytes())
}

/// The image type the leading bytes declare, as (mime, extension).
pub fn sniff_image(head: &[u8]) -> Option<(&'static str, &'static str)> {
    if starts(head, &[0x89, 0x50, 0x4e, 0x47]) {
        Some(("image/png", "png"))
    } else if starts(head, &[0xff, 0xd8, 0xff]) {
        Some(("image/jpeg", "jpg"))
    } else if starts(head, &[0x47, 0x49, 0x46, 0x38]) {
        Some(("image/gif", "gif"))
    } else if starts(head, &[0x52, 0x49, 0x46, 0x46]) && ascii(head, 8, "WEBP") {
        Some(("image/webp", "webp"))
    } else if ascii(head, 4, "ftyp") && ["heic", "heix", "mif1"].iter().any(|t| ascii(head, 8, t)) {
        Some(("image/heic", "heic"))
    } else {
        None
    }
}

/// True when the picker gave no usable type, so the bytes should decide.
pub fn untyped(mime: &str) -> bool {
    mime.is_empty() || mime == "application/octet-stream"
}

/// A display name for a sniffed image: `image:123` becomes `image-123.png`.
pub fn image_name(name: &str, ext: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if matches!(c, ':' | '/' | '\\') {
                '-'
            } else {
                c
            }
        })
        .collect();
    let has_ext = clean.rsplit_once('.').is_some_and(|(_, e)| {
        (2..=5).contains(&e.len()) && e.chars().all(|c| c.is_ascii_alphanumeric())
    });
    if has_ext {
        clean
    } else {
        format!("{clean}.{ext}")
    }
}

/// Gives an untyped pick the image type its bytes declare.
pub async fn fix_type(f: &mut PickedFile) {
    if !untyped(&f.mime) {
        return;
    }
    let head = f.read(0, 12).await.unwrap_or_default();
    if let Some((mime, ext)) = sniff_image(&head) {
        f.mime = mime.to_owned();
        f.name = image_name(&f.name, ext);
    }
}

const IMAGE_EXTS: [&str; 12] = [
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "heic", "heif", "tif", "tiff", "avif",
];

/// The browser's stand-in name for a picture with no file behind it (`image.png`).
pub fn is_unnamed(name: &str) -> bool {
    name.is_empty()
        || name.split_once('.').is_some_and(|(a, e)| {
            a.eq_ignore_ascii_case("image")
                && !e.is_empty()
                && e.chars().all(|c| c.is_alphanumeric() || c == '_')
        })
}

fn is_address(l: &str) -> bool {
    let lower = l.to_ascii_lowercase();
    ["http:", "https:", "data:", "file:"]
        .iter()
        .any(|p| lower.starts_with(p))
        && !l.chars().any(char::is_whitespace)
}

fn is_file_name(l: &str) -> bool {
    let ext_ok = l
        .rsplit_once('.')
        .is_some_and(|(_, e)| IMAGE_EXTS.contains(&e.to_ascii_lowercase().as_str()));
    l.len() <= 255 && ext_ok && !l.contains("://")
}

/// True when the text beside a pasted picture is only its name(s), path(s) or address.
fn incidental(text: &str) -> bool {
    text.split(['\n', '\r'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .all(|l| is_address(l) || is_file_name(l))
}

/// Indices of the pictures to attach from a paste of `(name, mime)` files beside `text`; empty
/// lets the text paste as usual.
pub fn pictures_to_attach(files: &[(String, String)], text: &str) -> Vec<usize> {
    let pictures: Vec<usize> = files
        .iter()
        .enumerate()
        .filter(|(_, (_, m))| m.starts_with("image/"))
        .map(|(i, _)| i)
        .collect();
    if pictures.is_empty() {
        return pictures;
    }
    // A named file was copied as a file (a screenshot from the desktop, a file manager copy).
    let named = pictures.iter().any(|&i| !is_unnamed(&files[i].0));
    if named || incidental(text) {
        pictures
    } else {
        Vec::new()
    }
}

thread_local! {
    static PASTED: Cell<u32> = const { Cell::new(0) };
}

/// A name for a picture pasted without one: `Pasted image 3.png`.
pub fn pasted_name(mime: &str) -> String {
    let n = PASTED.with(|p| {
        p.set(p.get() + 1);
        p.get()
    });
    let ext = mime
        .split('/')
        .nth(1)
        .and_then(|e| e.split('+').next())
        .filter(|e| !e.is_empty())
        .unwrap_or("png");
    format!(
        "Pasted image {n}.{}",
        if ext == "jpeg" { "jpg" } else { ext }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_untyped_photos() {
        assert_eq!(
            sniff_image(&[0x89, 0x50, 0x4e, 0x47, 0, 0]),
            Some(("image/png", "png"))
        );
        assert_eq!(
            sniff_image(b"RIFF\0\0\0\0WEBPVP8"),
            Some(("image/webp", "webp"))
        );
        assert_eq!(
            sniff_image(b"\0\0\0\x18ftypheic"),
            Some(("image/heic", "heic"))
        );
        assert_eq!(sniff_image(b"hello"), None);
        assert_eq!(
            image_name("image:1000014295", "jpg"),
            "image-1000014295.jpg"
        );
        assert_eq!(image_name("a.png", "jpg"), "a.png");
    }

    fn f(n: &str) -> (String, String) {
        (n.into(), "image/png".into())
    }

    #[test]
    fn paste_rules() {
        assert_eq!(pictures_to_attach(&[f("image.png")], ""), vec![0]);
        assert_eq!(
            pictures_to_attach(&[f("image.png")], "Screenshot 2026-11-01 at 10.02.png"),
            vec![0]
        );
        assert_eq!(
            pictures_to_attach(&[f("image.png")], "a.png\n/tmp/b.jpg"),
            vec![0]
        );
        assert!(pictures_to_attach(&[f("image.png")], "some prose here").is_empty());
        assert!(pictures_to_attach(&[f("image.png")], "see https://x.y/a.png now").is_empty());
        assert_eq!(pictures_to_attach(&[f("shot.png")], "prose"), vec![0]);
        assert!(pictures_to_attach(&[("a.txt".into(), "text/plain".into())], "").is_empty());
    }
}
