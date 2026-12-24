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
    let found = (param(vendor_id), param(renderer_id));
    // Browsers keep only a few contexts alive; this one has served.
    if let Some(ext) = call(
        &gl,
        "getExtension",
        &[JsValue::from_str("WEBGL_lose_context")],
    ) {
        call(&ext, "loseContext", &[]);
    }
    Some(found)
}

/// Whether a renderer draws on the CPU. No WebGL at all counts as software; a renderer whose
/// name is hidden or says nothing is unknown.
pub fn is_software(gpu: Option<&(String, String)>) -> Option<bool> {
    let Some((vendor, renderer)) = gpu else {
        return Some(true);
    };
    let name = format!("{vendor} {renderer}").to_lowercase();
    const SOFTWARE: [&str; 7] = [
        "swiftshader",
        "llvmpipe",
        "softpipe",
        "lavapipe",
        "swrast",
        "microsoft basic render",
        "software",
    ];
    if SOFTWARE.iter().any(|s| name.contains(s)) {
        return Some(true);
    }
    // What browsers answer in place of the real name.
    let renderer = renderer.trim().to_lowercase();
    let hidden = ["", "webkit webgl", "mozilla", "webgl"].contains(&renderer.as_str());
    (!hidden).then_some(false)
}

/// Whether this app is drawn by the CPU; None when that cannot be told. Looked up once: the
/// answer needs a WebGL context.
pub fn software_rendering() -> Option<bool> {
    thread_local! {
        static SOFTWARE: Option<bool> = is_software(gpu_renderer().as_ref());
    }
    SOFTWARE.with(|s| *s)
}

/// The motion preference ([`crate::state::look::motion`]).
const MOTION: &str = "motion";
/// Set while [`MOTION`] was turned off here and not by the user.
const MOTION_AUTO: &str = "motionAuto";

/// What to do with the motion preference: `Some(Some(v))` stores `v`, `Some(None)` clears what
/// was stored here before. A choice the user made is left alone.
fn motion_change(stored: Option<bool>, auto: bool, software: Option<bool>) -> Option<Option<bool>> {
    match (stored, software) {
        (None, Some(true)) => Some(Some(false)),
        // The GPU is back.
        (Some(false), Some(false)) if auto => Some(None),
        _ => None,
    }
}

/// Turns motion off where every frame is drawn by the CPU, shortly after start. Settings ›
/// Appearance › Motion turns it back on, for good.
pub fn calm_software_rendering(prefs: crate::state::Prefs) {
    use leptos::prelude::*;
    set_timeout(
        move || {
            let read = |k: &str| prefs.all.with_untracked(|m| m.get(k)?.as_bool());
            let auto = read(MOTION_AUTO) == Some(true);
            match motion_change(read(MOTION), auto, software_rendering()) {
                Some(Some(v)) => prefs.all.update(|m| {
                    m.insert(MOTION.into(), v.into());
                    m.insert(MOTION_AUTO.into(), true.into());
                }),
                Some(None) => prefs.all.update(|m| {
                    m.remove(MOTION);
                    m.remove(MOTION_AUTO);
                }),
                None => {}
            }
        },
        std::time::Duration::from_millis(1500),
    );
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
    fn software_renderers_are_recognised() {
        let is = |v: &str, r: &str| is_software(Some(&(v.to_owned(), r.to_owned())));
        for r in [
            "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero) (0x0000C0DE)), SwiftShader driver)",
            "Google SwiftShader",
            "llvmpipe (LLVM 17.0.6, 256 bits)",
            "softpipe",
            "ANGLE (Microsoft, Microsoft Basic Render Driver Direct3D11 vs_5_0 ps_5_0, D3D11)",
            "Apple Software Renderer",
        ] {
            assert_eq!(is("", r), Some(true), "{r}");
        }
        for r in [
            "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 Direct3D11 vs_5_0 ps_5_0, D3D11)",
            "Apple GPU",
            "Mesa Intel(R) UHD Graphics 620 (KBL GT2)",
        ] {
            assert_eq!(is("x", r), Some(false), "{r}");
        }
        assert_eq!(is("Mesa", ""), None);
        assert_eq!(is("WebKit", "WebKit WebGL"), None);
        assert_eq!(is_software(None), Some(true), "no WebGL");
    }

    #[test]
    fn motion_follows_the_renderer_until_the_user_chooses() {
        assert_eq!(motion_change(None, false, Some(true)), Some(Some(false)));
        assert_eq!(motion_change(None, false, None), None);
        assert_eq!(motion_change(None, false, Some(false)), None);
        // Turned back on in Appearance, software rendering or not.
        assert_eq!(motion_change(Some(true), true, Some(true)), None);
        assert_eq!(motion_change(Some(false), true, Some(false)), Some(None));
        // Turned off by the user.
        assert_eq!(motion_change(Some(false), false, Some(false)), None);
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
