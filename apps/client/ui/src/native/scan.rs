//! Scan to pair (#125): read a pairing QR code with the camera on Android (Tauri's official
//! barcode-scanner plugin, driven through `__TAURI_INTERNALS__.invoke` like its guest JS does)
//! or from a picture anywhere (decoded in Rust with `rqrr` after the browser draws it to a
//! canvas). What a code carries is checked by [`pairing_from_scan`] before it reaches the form.

use serde::Deserialize;
use serde_json::json;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use super::{invoke, is_tauri, platform, Platform};
use frogg_client_core::pairing::{parse_pair_input, PairTarget};

/// True where the camera scanner exists (the mobile shell; the plugin is mobile-only).
pub fn camera_available() -> bool {
    is_tauri() && matches!(platform(), Platform::Android | Platform::Ios)
}

#[derive(Deserialize)]
struct CameraPermission {
    camera: String,
}

#[derive(Deserialize)]
struct Scanned {
    content: String,
}

/// Why a camera scan did not produce a code.
#[derive(Debug, Clone, PartialEq)]
pub enum ScanError {
    /// The person closed the scanner.
    Cancelled,
    /// Camera permission was refused; the app settings are the way back.
    Denied,
    Failed(String),
}

impl ScanError {
    pub fn text(&self) -> String {
        match self {
            ScanError::Cancelled => "Scan cancelled".into(),
            ScanError::Denied => {
                "Frogg needs the camera to scan a pairing code. Allow it in the app's settings."
                    .into()
            }
            ScanError::Failed(e) => format!("Couldn't scan: {e}"),
        }
    }
}

/// Asks for the camera when needed, then opens the full-screen scanner for one QR code.
pub async fn scan_camera() -> Result<String, ScanError> {
    let state = invoke::<CameraPermission>("plugin:barcode-scanner|check_permissions", ())
        .await
        .map(|p| p.camera)
        .unwrap_or_else(|_| "prompt".into());
    let state = if state == "granted" {
        state
    } else {
        invoke::<CameraPermission>("plugin:barcode-scanner|request_permissions", ())
            .await
            .map(|p| p.camera)
            .map_err(ScanError::Failed)?
    };
    if state != "granted" {
        return Err(ScanError::Denied);
    }
    match invoke::<Scanned>(
        "plugin:barcode-scanner|scan",
        json!({ "formats": ["QR_CODE"], "windowed": false, "cameraDirection": "back" }),
    )
    .await
    {
        Ok(s) => Ok(s.content),
        Err(e) if e.to_lowercase().contains("cancel") => Err(ScanError::Cancelled),
        Err(e) if e.to_lowercase().contains("permission") => Err(ScanError::Denied),
        Err(e) => Err(ScanError::Failed(e)),
    }
}

/// Opens the app's system settings page (after a refused camera permission).
pub async fn open_app_settings() {
    let _ = invoke::<()>("plugin:barcode-scanner|open_app_settings", ()).await;
}

/// The first QR code in a picture (any format the browser can draw), or `None`.
pub async fn decode_image(bytes: &[u8], mime: &str) -> Result<Option<String>, String> {
    let (w, h, rgba) = rasterise(bytes, mime)
        .await
        .map_err(|_| "this picture couldn't be read".to_owned())?;
    Ok(decode_rgba(w, h, &rgba))
}

async fn rasterise(bytes: &[u8], mime: &str) -> Result<(usize, usize, Vec<u8>), JsValue> {
    let window = web_sys::window().ok_or("no window")?;
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let opts = web_sys::BlobPropertyBag::new();
    if !mime.is_empty() {
        opts.set_type(mime);
    }
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts)?;
    let bitmap: web_sys::ImageBitmap = JsFuture::from(window.create_image_bitmap_with_blob(&blob)?)
        .await?
        .dyn_into()?;
    // Big photos are scaled down: a QR code needs far fewer pixels than a camera takes.
    let (bw, bh) = (bitmap.width() as f64, bitmap.height() as f64);
    let scale = (1600.0 / bw.max(bh)).min(1.0);
    let (w, h) = ((bw * scale).round().max(1.0), (bh * scale).round().max(1.0));
    let canvas: web_sys::HtmlCanvasElement = window
        .document()
        .ok_or("no document")?
        .create_element("canvas")?
        .dyn_into()?;
    canvas.set_width(w as u32);
    canvas.set_height(h as u32);
    let ctx: web_sys::CanvasRenderingContext2d =
        canvas.get_context("2d")?.ok_or("no canvas")?.dyn_into()?;
    ctx.draw_image_with_image_bitmap_and_dw_and_dh(&bitmap, 0.0, 0.0, w, h)?;
    bitmap.close();
    let data = ctx.get_image_data(0.0, 0.0, w, h)?;
    Ok((w as usize, h as usize, data.data().0))
}

/// Decodes the first readable QR code from RGBA pixels (row-major, 4 bytes a pixel).
pub fn decode_rgba(width: usize, height: usize, rgba: &[u8]) -> Option<String> {
    if width == 0 || height == 0 || rgba.len() < width * height * 4 {
        return None;
    }
    let luma = |x: usize, y: usize| {
        let i = (y * width + x) * 4;
        let (r, g, b, a) = (
            rgba[i] as u32,
            rgba[i + 1] as u32,
            rgba[i + 2] as u32,
            rgba[i + 3] as u32,
        );
        // Transparent pixels read as white paper, so a QR saved with no background still scans.
        let y = (r * 299 + g * 587 + b * 114) / 1000;
        ((y * a + 255 * (255 - a)) / 255) as u8
    };
    let mut img = rqrr::PreparedImage::prepare_from_greyscale(width, height, luma);
    img.detect_grids()
        .into_iter()
        .find_map(|g| g.decode().ok().map(|(_, text)| text))
}

/// What a scanned code means for the pairing form: the text to drop into "Code or link", or why
/// it was refused. Only full pairing links and offers count; a bare code or a random URL in a QR
/// code means the wrong QR code, not something to pair with.
pub fn pairing_from_scan(content: &str) -> Result<String, &'static str> {
    let raw = content.trim();
    if raw.is_empty() {
        return Err("That QR code is empty.");
    }
    match parse_pair_input(raw, None, false) {
        Some(PairTarget::Offer { .. } | PairTarget::Direct { .. }) => Ok(raw.to_owned()),
        Some(PairTarget::Code { .. }) | None => Err(
            "That QR code isn't a Frogg pairing link. Scan the code on the host's Pair a device screen.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frogg_client_core::pairing::DirectPairingLink;
    use qrcodegen::{QrCode, QrCodeEcc};

    fn direct_link() -> String {
        DirectPairingLink {
            host: "10.0.0.5".into(),
            port: 6767,
            fingerprint: "sha256:abc".into(),
            pairing_code: Some("ABCDEFGH".into()),
            role: Some("operator".into()),
            ..Default::default()
        }
        .to_url("frogg-next")
    }

    /// Renders `text` as an RGBA QR image, `px` pixels a module, 4-module quiet zone.
    fn render(text: &str, px: usize) -> (usize, Vec<u8>) {
        let qr = QrCode::encode_text(text, QrCodeEcc::Medium).unwrap();
        let n = (qr.size() as usize + 8) * px;
        let mut out = vec![255u8; n * n * 4];
        for y in 0..n {
            for x in 0..n {
                let (mx, my) = ((x / px) as i32 - 4, (y / px) as i32 - 4);
                if qr.get_module(mx, my) {
                    let i = (y * n + x) * 4;
                    out[i..i + 3].fill(0);
                }
            }
        }
        (n, out)
    }

    #[test]
    fn decodes_a_rendered_pairing_qr() {
        let link = direct_link();
        let (n, rgba) = render(&link, 4);
        assert_eq!(decode_rgba(n, n, &rgba).as_deref(), Some(link.as_str()));
    }

    #[test]
    fn transparent_background_reads_as_white() {
        let (n, mut rgba) = render("frogg://pair#offer=abc", 3);
        for px in rgba.chunks_mut(4) {
            if px[0] == 255 {
                px[3] = 0;
                px[..3].fill(0);
            }
        }
        assert_eq!(
            decode_rgba(n, n, &rgba).as_deref(),
            Some("frogg://pair#offer=abc")
        );
    }

    #[test]
    fn no_code_in_blank_or_short_buffers() {
        assert_eq!(decode_rgba(20, 20, &vec![255; 20 * 20 * 4]), None);
        assert_eq!(decode_rgba(20, 20, &[0; 8]), None);
        assert_eq!(decode_rgba(0, 0, &[]), None);
    }

    #[test]
    fn accepts_pairing_links() {
        let link = direct_link();
        assert_eq!(pairing_from_scan(&format!("  {link}\n")), Ok(link));
        let tampered = direct_link().replace("fp=sha256", "fp=md5");
        assert!(pairing_from_scan(&tampered).is_err());
    }

    #[test]
    fn refuses_codes_urls_and_empty() {
        assert!(pairing_from_scan("").is_err());
        assert!(pairing_from_scan("   ").is_err());
        assert!(pairing_from_scan("ABCD-EFGH").is_err());
        assert!(pairing_from_scan("https://example.com/menu").is_err());
        assert!(pairing_from_scan("hello").is_err());
    }
}
