//! Copy an image the user is looking at, to paste elsewhere. It goes on the clipboard as a PNG, the
//! one type every app takes. The desktop and Android shells write it natively (`clipboard_write_image`
//! in src-tauri/src/lib.rs); a browser uses its async clipboard.

use std::future::Future;

use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{future_to_promise, JsFuture};

use super::save_image::{base64, fetch_bytes};
use super::{invoke, is_tauri, js_error};

/// The image as a PNG blob, redrawn when it is another type.
async fn png(src: &str) -> Result<web_sys::Blob, String> {
    let (bytes, mime) = fetch_bytes(src)
        .await
        .map_err(|_| "This picture can't be read from here. Save it instead.".to_owned())?;
    if bytes.starts_with(b"\x89PNG") {
        return blob(&bytes, "image/png");
    }
    let url = web_sys::Url::create_object_url_with_blob(&blob(&bytes, &mime)?).map_err(js_error)?;
    let drawn = draw(&url).await;
    let _ = web_sys::Url::revoke_object_url(&url);
    drawn
}

fn blob(bytes: &[u8], mime: &str) -> Result<web_sys::Blob, String> {
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type(mime);
    web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts).map_err(js_error)
}

async fn draw(url: &str) -> Result<web_sys::Blob, String> {
    let img = web_sys::HtmlImageElement::new().map_err(js_error)?;
    img.set_src(url);
    JsFuture::from(img.decode()).await.map_err(js_error)?;
    // An SVG may not say how big it is.
    let or = |n: u32| if n == 0 { 1024 } else { n };
    let (w, h) = (or(img.natural_width()), or(img.natural_height()));
    let canvas: web_sys::HtmlCanvasElement = web_sys::window()
        .and_then(|w| w.document())
        .ok_or("no document")?
        .create_element("canvas")
        .map_err(js_error)?
        .unchecked_into();
    canvas.set_width(w);
    canvas.set_height(h);
    let ctx: web_sys::CanvasRenderingContext2d = canvas
        .get_context("2d")
        .map_err(js_error)?
        .ok_or("no canvas")?
        .unchecked_into();
    ctx.draw_image_with_html_image_element_and_dw_and_dh(
        &img,
        0.0,
        0.0,
        f64::from(w),
        f64::from(h),
    )
    .map_err(js_error)?;
    let made = js_sys::Promise::new(&mut |resolve, _| {
        let _ = canvas.to_blob(&resolve);
    });
    JsFuture::from(made)
        .await
        .map_err(js_error)?
        .dyn_into()
        .map_err(|_| "the picture couldn't be converted".to_owned())
}

/// `navigator.clipboard.write([new ClipboardItem({ "image/png": promise })])`. The item takes the
/// promise so the write itself starts within the click, as Safari requires.
fn browser_write(src: String) -> Result<js_sys::Promise, String> {
    let get = |o: &JsValue, k: &str| js_sys::Reflect::get(o, &k.into()).map_err(js_error);
    let unsupported = || "This browser can't copy pictures. Save it instead.".to_owned();
    let window = web_sys::window().ok_or("no window")?;
    let item: js_sys::Function = get(&window, "ClipboardItem")?
        .dyn_into()
        .map_err(|_| unsupported())?;
    // Missing on pages not served over https.
    let clipboard = get(&window.navigator(), "clipboard")?;
    if clipboard.is_undefined() {
        return Err(unsupported());
    }
    let write: js_sys::Function = get(&clipboard, "write")?
        .dyn_into()
        .map_err(|_| unsupported())?;
    let data = js_sys::Object::new();
    let made = future_to_promise(async move {
        png(&src)
            .await
            .map(JsValue::from)
            .map_err(|e| js_sys::Error::new(&e).into())
    });
    js_sys::Reflect::set(&data, &"image/png".into(), &made).map_err(js_error)?;
    let item = js_sys::Reflect::construct(&item, &js_sys::Array::of1(&data)).map_err(js_error)?;
    write
        .call1(&clipboard, &js_sys::Array::of1(&item))
        .map_err(js_error)?
        .dyn_into()
        .map_err(js_error)
}

/// Copies the image at `src`. Call it straight from the click; the browser's part starts now.
pub fn copy_image(src: String) -> impl Future<Output = Result<(), String>> {
    let started = (!is_tauri()).then(|| browser_write(src.clone()));
    async move {
        if let Some(write) = started {
            return JsFuture::from(write?).await.map(|_| ()).map_err(js_error);
        }
        let png = png(&src).await?;
        let buf = JsFuture::from(png.array_buffer()).await.map_err(js_error)?;
        let data = base64(&js_sys::Uint8Array::new(&buf).to_vec());
        invoke("clipboard_write_image", serde_json::json!({ "data": data })).await
    }
}
