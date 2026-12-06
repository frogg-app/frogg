//! Desktop settings and diagnostics (#137): the shell's `desktop_*` commands
//! (src-tauri `desktop.rs`), the webview's GPU info and the diagnostics report text.
//! Only meaningful in the desktop shell; check [`is_desktop`] first.

use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use super::{invoke, platform, Platform};

/// True in the desktop shell (Windows, macOS, Linux); false on the web and mobile.
pub fn is_desktop() -> bool {
    is_desktop_platform(platform())
}

pub fn is_desktop_platform(p: Platform) -> bool {
    matches!(p, Platform::Windows | Platform::Mac | Platform::Linux)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesktopSettings {
    pub launch_at_login: bool,
    pub start_hidden: bool,
    pub show_tray: bool,
    pub close_to_tray: bool,
    pub zoom: f64,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            launch_at_login: false,
            start_hidden: false,
            show_tray: true,
            close_to_tray: false,
            zoom: 1.0,
        }
    }
}

/// What the shell knows about itself and the machine.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesktopInfo {
    pub version: String,
    pub os: String,
    pub os_version: String,
    pub arch: String,
    pub locale: Option<String>,
    pub webview: String,
    pub log_dir: Option<String>,
    pub data_dir: Option<String>,
    pub config_dir: Option<String>,
    pub downloads_dir: Option<String>,
    pub log_file: Option<String>,
}

pub async fn settings() -> Result<DesktopSettings, String> {
    invoke("desktop_settings", ()).await
}

/// Applies and saves; returns what the shell kept.
pub async fn set(settings: &DesktopSettings) -> Result<DesktopSettings, String> {
    invoke("desktop_set", serde_json::json!({ "settings": settings })).await
}

pub async fn info() -> Result<DesktopInfo, String> {
    invoke("desktop_info", ()).await
}

/// Opens `logs`, `data`, `config` or `downloads` in the file manager.
pub async fn open_folder(which: &str) -> Result<(), String> {
    invoke("desktop_open_folder", serde_json::json!({ "which": which })).await
}

pub async fn reset_window() -> Result<(), String> {
    invoke("desktop_reset_window", ()).await
}

pub async fn clear_webview_data() -> Result<(), String> {
    invoke("desktop_clear_webview_data", ()).await
}

/// Zoom steps offered in settings (percent).
pub const ZOOM_STEPS: [u32; 9] = [67, 80, 90, 100, 110, 125, 150, 175, 200];

/// The step nearest a zoom factor, for showing the current value.
pub fn zoom_step(zoom: f64) -> u32 {
    let pct = zoom * 100.0;
    *ZOOM_STEPS
        .iter()
        .min_by(|a, b| {
            (f64::from(**a) - pct)
                .abs()
                .total_cmp(&(f64::from(**b) - pct).abs())
        })
        .unwrap_or(&100)
}

/// GPU vendor and renderer the webview draws with (WebGL's debug renderer info; the masked
/// values when the browser hides it). `None` when WebGL is unavailable.
pub fn gpu_renderer() -> Option<(String, String)> {
    use js_sys::{Array, Function, Reflect};
    let doc = web_sys::window()?.document()?;
    let canvas: JsValue = doc.create_element("canvas").ok()?.into();
    let call = |target: &JsValue, name: &str, args: &[JsValue]| -> Option<JsValue> {
        let f: Function = Reflect::get(target, &JsValue::from_str(name))
            .ok()?
            .dyn_into()
            .ok()?;
        let arr = Array::new();
        for a in args {
            arr.push(a);
        }
        f.apply(target, &arr)
            .ok()
            .filter(|v| !v.is_null() && !v.is_undefined())
    };
    let gl = call(&canvas, "getContext", &[JsValue::from_str("webgl")]).or_else(|| {
        call(
            &canvas,
            "getContext",
            &[JsValue::from_str("experimental-webgl")],
        )
    })?;
    let unmasked = call(
        &gl,
        "getExtension",
        &[JsValue::from_str("WEBGL_debug_renderer_info")],
    )
    .is_some();
    // UNMASKED_VENDOR/RENDERER_WEBGL, else plain VENDOR/RENDERER.
    let (vendor_id, renderer_id) = if unmasked {
        (0x9245u32, 0x9246u32)
    } else {
        (0x1F00, 0x1F01)
    };
    let param = |id: u32| {
        call(&gl, "getParameter", &[JsValue::from(id)])
            .and_then(|v| v.as_string())
            .unwrap_or_default()
    };
    Some((param(vendor_id), param(renderer_id)))
}

/// Everything a bug report needs from this device, as plain text.
pub struct Report<'a> {
    pub info: &'a DesktopInfo,
    pub settings: &'a DesktopSettings,
    pub gpu: Option<(String, String)>,
    pub user_agent: &'a str,
    pub screen: Option<(f64, f64, f64)>,
    pub host: Option<&'a str>,
}

fn or_unknown(v: &Option<String>) -> &str {
    v.as_deref().filter(|s| !s.is_empty()).unwrap_or("unknown")
}

pub fn report_text(r: &Report) -> String {
    let i = r.info;
    let s = r.settings;
    let on = |b: bool| if b { "on" } else { "off" };
    let mut lines = vec![
        "Frogg Next desktop diagnostics".to_owned(),
        format!("App version: {}", i.version),
        format!("UI version: {}", env!("CARGO_PKG_VERSION")),
        format!("OS: {} {} ({})", i.os, i.os_version, i.arch),
        format!("Locale: {}", or_unknown(&i.locale)),
        format!("Webview: {}", i.webview),
        format!("User agent: {}", r.user_agent),
    ];
    match &r.gpu {
        Some((v, rend)) => {
            lines.push(format!(
                "GPU vendor: {}",
                if v.is_empty() { "unknown" } else { v }
            ));
            lines.push(format!(
                "GPU renderer: {}",
                if rend.is_empty() { "unknown" } else { rend }
            ));
        }
        None => lines.push("GPU: WebGL unavailable (software rendering or disabled)".to_owned()),
    }
    if let Some((w, h, dpr)) = r.screen {
        lines.push(format!("Screen: {w}x{h} @{dpr}x"));
    }
    lines.push(format!("Connected host: {}", r.host.unwrap_or("none")));
    lines.push(format!(
        "Settings: login={} tray={} close-to-tray={} start-hidden={} zoom={}%",
        on(s.launch_at_login),
        on(s.show_tray),
        on(s.close_to_tray),
        on(s.start_hidden),
        (s.zoom * 100.0).round()
    ));
    lines.push(format!("Log folder: {}", or_unknown(&i.log_dir)));
    lines.push(format!("Log file: {}", or_unknown(&i.log_file)));
    lines.push(format!("Data folder: {}", or_unknown(&i.data_dir)));
    lines.push(format!("Config folder: {}", or_unknown(&i.config_dir)));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_desktop_platforms() {
        assert!(is_desktop_platform(Platform::Linux));
        assert!(is_desktop_platform(Platform::Mac));
        assert!(is_desktop_platform(Platform::Windows));
        assert!(!is_desktop_platform(Platform::Web));
        assert!(!is_desktop_platform(Platform::Android));
        assert!(!is_desktop_platform(Platform::Ios));
    }

    #[test]
    fn zoom_snaps_to_nearest_step() {
        assert_eq!(zoom_step(1.0), 100);
        assert_eq!(zoom_step(1.12), 110);
        assert_eq!(zoom_step(0.1), 67);
        assert_eq!(zoom_step(5.0), 200);
    }

    #[test]
    fn settings_decode_partial_shell_replies() {
        let s: DesktopSettings = serde_json::from_str(r#"{"closeToTray":true}"#).unwrap();
        assert!(s.close_to_tray && s.show_tray);
        assert_eq!(s.zoom, 1.0);
    }

    #[test]
    fn report_lists_versions_gpu_and_paths() {
        let info = DesktopInfo {
            version: "1.2.3".into(),
            os: "linux".into(),
            os_version: "24.04".into(),
            arch: "x86_64".into(),
            webview: "2.44".into(),
            log_dir: Some("/logs".into()),
            ..Default::default()
        };
        let settings = DesktopSettings::default();
        let text = report_text(&Report {
            info: &info,
            settings: &settings,
            gpu: Some(("Intel".into(), String::new())),
            user_agent: "UA",
            screen: Some((1920.0, 1080.0, 2.0)),
            host: None,
        });
        assert!(text.contains("App version: 1.2.3"));
        assert!(text.contains("OS: linux 24.04 (x86_64)"));
        assert!(text.contains("GPU vendor: Intel"));
        assert!(text.contains("GPU renderer: unknown"));
        assert!(text.contains("Log folder: /logs"));
        assert!(text.contains("Data folder: unknown"));
        assert!(text.contains("Screen: 1920x1080 @2x"));
        assert!(text.contains("Connected host: none"));
        assert!(text.contains("zoom=100%"));
    }

    #[test]
    fn report_without_webgl() {
        let info = DesktopInfo::default();
        let settings = DesktopSettings::default();
        let text = report_text(&Report {
            info: &info,
            settings: &settings,
            gpu: None,
            user_agent: "",
            screen: None,
            host: Some("box"),
        });
        assert!(text.contains("WebGL unavailable"));
        assert!(text.contains("Connected host: box"));
        assert!(!text.contains("Screen:"));
    }
}
