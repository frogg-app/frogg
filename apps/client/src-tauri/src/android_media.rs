//! Copy an image, or save it to the gallery, on Android (the lightbox's menu and buttons). The WebView ignores
//! `<a download>`, so the UI hands the image here: the bytes it read itself (data:, blob: and
//! same-origin URLs), or an http(s) URL this side downloads when the WebView couldn't read it.
//! The bytes go to the cache, then `MediaPlugin.kt` copies them into MediaStore Pictures/Frogg.

use serde::{Deserialize, Serialize};
use tauri::plugin::{Builder as PluginBuilder, PluginHandle, TauriPlugin};
use tauri::{AppHandle, Manager, Runtime};

/// Largest image saved (a sanity cap for the URL download).
const MAX_BYTES: usize = 64 * 1024 * 1024;

struct Native<R: Runtime>(PluginHandle<R>);

/// The Kotlin side (`app.frogg.next.MediaPlugin`) as a plugin.
pub fn plugin<R: Runtime>() -> TauriPlugin<R> {
    PluginBuilder::new("frogg-media")
        .setup(|app, api| {
            let handle = api.register_android_plugin("app.frogg.next", "MediaPlugin")?;
            app.manage(Native(handle));
            Ok(())
        })
        .build()
}

#[derive(Serialize)]
struct SaveArgs {
    path: String,
    name: String,
    mime: String,
}

#[derive(Deserialize)]
struct Saved {
    uri: String,
}

/// Downloads an http(s) image; returns its bytes and Content-Type.
pub async fn download(url: &str) -> Result<(Vec<u8>, Option<String>), String> {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("only http(s) images can be downloaded".into());
    }
    let res = crate::android_updates::http()?
        .get(url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?;
    if res.content_length().is_some_and(|n| n as usize > MAX_BYTES) {
        return Err("the image is too large".into());
    }
    let mime = res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or(v).trim().to_owned());
    let bytes = res.bytes().await.map_err(|e| e.to_string())?;
    if bytes.len() > MAX_BYTES {
        return Err("the image is too large".into());
    }
    Ok((bytes.to_vec(), mime))
}

/// Writes `bytes` into Pictures/Frogg as `name`; returns the gallery content URI.
pub fn save<R: Runtime>(
    app: &AppHandle<R>,
    name: &str,
    mime: &str,
    bytes: &[u8],
) -> Result<String, String> {
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("save-image");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let path = dir.join(format!("{stamp}.bin"));
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    let saved = app
        .state::<Native<R>>()
        .0
        .run_mobile_plugin::<Saved>(
            "saveImage",
            SaveArgs {
                path: path.to_string_lossy().into_owned(),
                name: name.to_owned(),
                mime: mime.to_owned(),
            },
        )
        .map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&path);
    saved.map(|s| s.uri)
}

#[derive(Serialize)]
struct CopyArgs {
    path: String,
}

/// Puts a PNG on the clipboard. The clip points at a file of ours that other apps read when they
/// paste, so the file stays until the next copy.
pub fn copy<R: Runtime>(app: &AppHandle<R>, png: &[u8]) -> Result<(), String> {
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("copied-image");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // A new name each time: apps cache what they pasted by its address.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let path = dir.join(format!("image-{stamp}.png"));
    std::fs::write(&path, png).map_err(|e| e.to_string())?;
    app.state::<Native<R>>()
        .0
        .run_mobile_plugin::<serde_json::Value>(
            "copyImage",
            CopyArgs {
                path: path.to_string_lossy().into_owned(),
            },
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
}
