//! Files the user picked, pasted or dropped. The content stays where it is (on disk, or a browser
//! `Blob`) and is read a range at a time, so a large upload never sits in memory whole.

use std::sync::Arc;

use leptos::__reexports::send_wrapper::SendWrapper;
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::JsFuture;

use super::{invoke, js_error, tauri_invoke};

/// The device's attachment limit in MB, as text; "0" is no limit.
pub const LIMIT_PREF: &str = "attachmentLimitMb";
/// How much [`PickedFile::bytes`] asks for at a time.
const READ_STEP: u64 = 4 * 1024 * 1024;

#[derive(Clone)]
pub struct PickedFile {
    pub name: String,
    pub mime: String,
    pub size: u64,
    source: Source,
}

#[derive(Clone)]
enum Source {
    Blob(SendWrapper<web_sys::Blob>),
    Shell(Arc<ShellFile>),
}

/// A file the shell holds open under `id`, closed there when the last clone goes.
struct ShellFile {
    id: u32,
}

impl Drop for ShellFile {
    fn drop(&mut self) {
        let id = self.id;
        wasm_bindgen_futures::spawn_local(async move {
            let _ = invoke::<()>("release_picked", serde_json::json!({ "id": id })).await;
        });
    }
}

impl PickedFile {
    /// A browser `File`, read lazily.
    pub fn from_web(file: web_sys::File) -> Self {
        Self {
            name: file.name(),
            mime: file.type_(),
            size: file.size() as u64,
            source: Source::Blob(SendWrapper::new(file.into())),
        }
    }

    /// A file the shell opened for `pick_files`.
    pub(super) fn from_shell(id: u32, name: String, mime: String, size: u64) -> Self {
        Self {
            name,
            mime,
            size,
            source: Source::Shell(Arc::new(ShellFile { id })),
        }
    }

    /// The bytes `[start, end)`, short at the end of the file.
    pub async fn read(&self, start: u64, end: u64) -> Result<Vec<u8>, String> {
        let value: JsValue = match &self.source {
            Source::Blob(blob) => {
                let part = blob
                    .slice_with_f64_and_f64(start as f64, end as f64)
                    .map_err(js_error)?;
                JsFuture::from(part.array_buffer())
                    .await
                    .map_err(js_error)?
            }
            Source::Shell(file) => {
                let args = serde_json::json!({ "id": file.id, "start": start, "end": end });
                let args = js_sys::JSON::parse(&args.to_string()).map_err(js_error)?;
                JsFuture::from(tauri_invoke("read_picked", &args).map_err(js_error)?)
                    .await
                    .map_err(js_error)?
            }
        };
        Ok(js_sys::Uint8Array::new(&value).to_vec())
    }

    /// The whole file, for content the app itself needs (a picture, a backup). Refuses one over
    /// `max`, which it would have to hold in memory.
    pub async fn bytes(&self, max: u64) -> Result<Vec<u8>, String> {
        if self.size > max {
            return Err(too_large(&self.name, max));
        }
        let mut out = Vec::with_capacity(self.size as usize);
        while (out.len() as u64) < self.size {
            let at = out.len() as u64;
            let part = self.read(at, (at + READ_STEP).min(self.size)).await?;
            if part.is_empty() {
                break;
            }
            out.extend(part);
        }
        Ok(out)
    }
}

fn too_large(name: &str, max: u64) -> String {
    let mb = max / (1024 * 1024);
    if mb >= 1024 && mb % 1024 == 0 {
        format!("{name} is larger than {} GB", mb / 1024)
    } else {
        format!("{name} is larger than {mb} MB")
    }
}

/// The saved limit in bytes; `None` when there is none.
fn limit_bytes(pref: &str) -> Option<u64> {
    pref.parse::<u64>()
        .ok()
        .filter(|mb| *mb > 0)
        .map(|mb| mb.saturating_mul(1024 * 1024))
}

/// Refuses a file over the limit this device set in Settings.
pub fn check_limit(name: &str, size: u64) -> Result<(), String> {
    let pref: String = crate::state::get().prefs.get_untracked(LIMIT_PREF);
    match limit_bytes(&pref) {
        Some(max) if size > max => Err(format!(
            "{}, the limit set in Settings → Chat",
            too_large(name, max)
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_is_off_unless_set() {
        assert_eq!(limit_bytes("0"), None);
        assert_eq!(limit_bytes(""), None);
        assert_eq!(limit_bytes("25"), Some(25 * 1024 * 1024));
    }

    #[test]
    fn names_the_limit() {
        assert_eq!(too_large("a.zip", 100 << 20), "a.zip is larger than 100 MB");
        assert_eq!(too_large("a.zip", 1 << 30), "a.zip is larger than 1 GB");
    }
}
