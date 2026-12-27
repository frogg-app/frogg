//! Save an image the user is looking at (the lightbox's Save button). `src` may be http(s), data:
//! or blob:. Android's WebView ignores `<a download>`, so there the shell writes it into the
//! gallery (Pictures/Frogg, `save_image` in src-tauri/src/android_media.rs). Desktop and the web
//! download it with `<a download>`.

use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

use super::{invoke, js_error, open_external, platform, sniff, Platform};

/// Where the image went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Saved {
    /// Android: in the gallery.
    Gallery,
    /// A browser download started.
    Downloaded,
    /// A cross-origin image the page couldn't read: opened in the browser to save from there.
    Opened,
}

fn is_http(src: &str) -> bool {
    let l = src.to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

/// Reads the image through the WebView (works for data:, blob: and readable http(s) URLs).
pub(super) async fn fetch_bytes(src: &str) -> Result<(Vec<u8>, String), String> {
    let w = web_sys::window().ok_or("no window")?;
    let res: web_sys::Response = JsFuture::from(w.fetch_with_str(src))
        .await
        .map_err(js_error)?
        .dyn_into()
        .map_err(js_error)?;
    if !res.ok() {
        return Err(format!("HTTP {}", res.status()));
    }
    let blob: web_sys::Blob = JsFuture::from(res.blob().map_err(js_error)?)
        .await
        .map_err(js_error)?
        .dyn_into()
        .map_err(js_error)?;
    let buf = JsFuture::from(blob.array_buffer())
        .await
        .map_err(js_error)?;
    Ok((js_sys::Uint8Array::new(&buf).to_vec(), blob.type_()))
}

pub(super) fn base64(bytes: &[u8]) -> String {
    let bin: String = bytes.iter().map(|b| char::from(*b)).collect();
    web_sys::window()
        .and_then(|w| w.btoa(&bin).ok())
        .unwrap_or_default()
}

fn ext_for(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "image/avif" => "avif",
        "image/bmp" => "bmp",
        "image/heic" => "heic",
        _ => "png",
    }
}

/// A file name: the alt text or the URL's last segment, cleaned, with the type's extension.
fn file_name(src: &str, alt: &str, ext: &str) -> String {
    let from_url = || {
        is_http(src)
            .then(|| src.split(['?', '#']).next().unwrap_or(src))
            .and_then(|u| u.rsplit('/').next())
            .map(str::to_owned)
    };
    let raw = Some(alt.trim())
        .filter(|a| !a.is_empty() && *a != "Image")
        .map(str::to_owned)
        .or_else(from_url)
        .unwrap_or_default();
    let stem = raw
        .rsplit_once('.')
        .filter(|(_, e)| (2..=5).contains(&e.len()) && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .map_or(raw.as_str(), |(s, _)| s);
    let clean: String = stem
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ') {
                c
            } else {
                '-'
            }
        })
        .take(60)
        .collect();
    let clean = clean.trim_matches(['-', '.', ' ']);
    let stem = if clean.is_empty() {
        "frogg-image"
    } else {
        clean
    };
    format!("{stem}.{ext}")
}

fn download(name: &str, mime: &str, bytes: &[u8]) -> Result<(), String> {
    let doc = web_sys::window()
        .and_then(|w| w.document())
        .ok_or("no document")?;
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type(mime);
    let blob =
        web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts).map_err(js_error)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(js_error)?;
    let a: web_sys::HtmlAnchorElement = doc.create_element("a").map_err(js_error)?.unchecked_into();
    a.set_href(&url);
    a.set_download(name);
    a.click();
    let _ = web_sys::Url::revoke_object_url(&url);
    Ok(())
}

/// Saves the image at `src`; `alt` names the file when it reads like one.
pub async fn save_image(src: &str, alt: &str) -> Result<Saved, String> {
    let read = fetch_bytes(src).await;
    let typed = |bytes: &[u8], mime: String| -> String {
        if mime.starts_with("image/") {
            mime
        } else {
            sniff::sniff_image(bytes)
                .map_or("image/png", |(m, _)| m)
                .to_owned()
        }
    };
    if platform() == Platform::Android {
        let args = match read {
            Ok((bytes, mime)) => {
                let mime = typed(&bytes, mime);
                serde_json::json!({
                    "name": file_name(src, alt, ext_for(&mime)),
                    "mime": mime,
                    "data": base64(&bytes),
                })
            }
            // Cross-origin without CORS: the shell downloads it instead.
            Err(_) if is_http(src) => serde_json::json!({
                "name": file_name(src, alt, "png"),
                "url": src,
            }),
            Err(e) => return Err(e),
        };
        invoke::<String>("save_image", args).await?;
        return Ok(Saved::Gallery);
    }
    match read {
        Ok((bytes, mime)) => {
            let mime = typed(&bytes, mime);
            download(&file_name(src, alt, ext_for(&mime)), &mime, &bytes)?;
            Ok(Saved::Downloaded)
        }
        Err(_) if is_http(src) => {
            open_external(src);
            Ok(Saved::Opened)
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::file_name;

    #[test]
    fn names_from_alt_or_url() {
        assert_eq!(
            file_name("data:image/png;base64,x", "Image", "png"),
            "frogg-image.png"
        );
        assert_eq!(
            file_name("https://h/a/shot.jpeg?x=1", "", "jpg"),
            "shot.jpg"
        );
        assert_eq!(
            file_name("blob:x", "my photo.webp", "webp"),
            "my photo.webp"
        );
        assert_eq!(file_name("blob:x", "a/b:c", "png"), "a-b-c.png");
    }
}
