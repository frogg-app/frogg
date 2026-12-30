//! What the Files viewer can play or picture, by file name. The daemon only knows a few picture
//! types and calls the rest binary, so the client decides; that also covers older daemons.

use std::sync::Arc;

use super::html_page::ext_of;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    /// Anything an `<img>` may show. HEIC and TIFF fall back to a decoder where it can't.
    Image,
    Video,
    Audio,
    Pdf,
    Font,
}

impl MediaKind {
    /// Largest file read for viewing. It is held in memory whole.
    pub fn limit(self) -> u64 {
        match self {
            MediaKind::Image => 50_000_000,
            MediaKind::Pdf => 100_000_000,
            MediaKind::Video | MediaKind::Audio => 200_000_000,
            MediaKind::Font => 30_000_000,
        }
    }
}

/// How `path` shows, and the type to give the WebView. SVG is not here: it has a source.
pub fn media_kind(path: &str) -> Option<(MediaKind, &'static str)> {
    use MediaKind::*;
    Some(match ext_of(path).as_str() {
        "png" | "apng" => (Image, "image/png"),
        "jpg" | "jpeg" | "jfif" => (Image, "image/jpeg"),
        "gif" => (Image, "image/gif"),
        "webp" => (Image, "image/webp"),
        "avif" => (Image, "image/avif"),
        "bmp" => (Image, "image/bmp"),
        "ico" => (Image, "image/x-icon"),
        "heic" | "heif" => (Image, "image/heic"),
        "tif" | "tiff" => (Image, "image/tiff"),
        // A .mov is nearly always MP4 inside; Chromium refuses it as video/quicktime.
        "mp4" | "m4v" | "mov" => (Video, "video/mp4"),
        // Chromium reads the Matroska inside a .mkv as WebM.
        "webm" | "mkv" => (Video, "video/webm"),
        "ogv" => (Video, "video/ogg"),
        "3gp" => (Video, "video/3gpp"),
        "mp3" => (Audio, "audio/mpeg"),
        "m4a" => (Audio, "audio/mp4"),
        "aac" => (Audio, "audio/aac"),
        "wav" => (Audio, "audio/wav"),
        "flac" => (Audio, "audio/flac"),
        "ogg" | "oga" | "opus" => (Audio, "audio/ogg"),
        "weba" => (Audio, "audio/webm"),
        "aif" | "aiff" => (Audio, "audio/aiff"),
        "pdf" => (Pdf, "application/pdf"),
        "ttf" => (Font, "font/ttf"),
        "otf" => (Font, "font/otf"),
        "woff" => (Font, "font/woff"),
        "woff2" => (Font, "font/woff2"),
        _ => return None,
    })
}

/// The decoder (`assets/viewers/viewer.js`) for a picture the WebView could not show.
pub fn decoder(mime: &str) -> Option<&'static str> {
    match mime {
        "image/heic" => Some("heic"),
        "image/tiff" => Some("tiff"),
        _ => None,
    }
}

/// A file's bytes held by the WebView, outside the app's own memory, until the last clone drops.
#[derive(Debug, Clone, PartialEq)]
pub struct BlobUrl(Arc<Url>);

#[derive(Debug, PartialEq)]
struct Url(String);

impl Drop for Url {
    fn drop(&mut self) {
        let _ = web_sys::Url::revoke_object_url(&self.0);
    }
}

impl BlobUrl {
    pub fn new(bytes: &[u8], mime: &str) -> Option<Self> {
        let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
        let opts = web_sys::BlobPropertyBag::new();
        opts.set_type(mime);
        let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts).ok()?;
        let url = web_sys::Url::create_object_url_with_blob(&blob).ok()?;
        Some(Self(Arc::new(Url(url))))
    }

    pub fn as_str(&self) -> &str {
        &self.0 .0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_by_name() {
        let kind = |p| media_kind(p).map(|(k, _)| k);
        assert_eq!(kind("build/play/sound-minute.mp4"), Some(MediaKind::Video));
        assert_eq!(kind("IMG_0001.MOV"), Some(MediaKind::Video));
        assert_eq!(kind("a.mp3"), Some(MediaKind::Audio));
        assert_eq!(kind("a.pdf"), Some(MediaKind::Pdf));
        assert_eq!(kind("IMG_0001.HEIC"), Some(MediaKind::Image));
        assert_eq!(kind("logo.svg"), None);
        // TypeScript, not an MPEG transport stream.
        assert_eq!(kind("main.ts"), None);
        assert_eq!(kind("mp4"), None);
    }

    #[test]
    fn only_undecodable_pictures_have_a_decoder() {
        assert_eq!(decoder(media_kind("a.heif").unwrap().1), Some("heic"));
        assert_eq!(decoder(media_kind("a.tif").unwrap().1), Some("tiff"));
        assert_eq!(decoder(media_kind("a.png").unwrap().1), None);
    }
}
