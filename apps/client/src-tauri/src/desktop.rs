//! Desktop-only app settings and diagnostics (#137): launch at login, tray and close behaviour,
//! window zoom, log/data folders, webview data and the facts a diagnostics report needs.
//!
//! Settings persist as `desktop.json` in the app config dir (launch at login lives in the OS,
//! through tauri-plugin-autostart). The pure parts (normalising, zoom steps, the close decision)
//! are host-tested below.
//!
//! Commands:
//! - `desktop_settings` → `DesktopSettings` (with `launchAtLogin` read from the OS)
//! - `desktop_set { settings }` → the normalised settings, applied and saved
//! - `desktop_info` → `DesktopInfo` (versions, OS, webview, folders)
//! - `desktop_open_folder { which }` (`logs` | `data` | `config` | `downloads`)
//! - `desktop_reset_window` (default size, centred)
//! - `desktop_clear_webview_data` (cookies, storage and cache of every window)

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Runtime, WebviewWindow, WindowEvent};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_opener::OpenerExt;

pub const ZOOM_MIN: f64 = 0.5;
pub const ZOOM_MAX: f64 = 2.0;
/// Argument the login item launches with; starts in the tray when `start_hidden`.
pub const AUTOSTART_ARG: &str = "--autostart";
const FILE: &str = "desktop.json";
const TRAY_ID: &str = "main";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesktopSettings {
    /// Mirrors the OS login item; not stored in the file.
    pub launch_at_login: bool,
    /// When launched at login, stay in the tray instead of opening the window.
    pub start_hidden: bool,
    pub show_tray: bool,
    /// Closing the main window hides it to the tray rather than quitting.
    pub close_to_tray: bool,
    /// Webview zoom factor for every window (1.0 = 100%).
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

/// Rounds the zoom to whole percent and keeps it in range; NaN falls back to 100%.
pub fn clamp_zoom(z: f64) -> f64 {
    if !z.is_finite() {
        return 1.0;
    }
    (z.clamp(ZOOM_MIN, ZOOM_MAX) * 100.0).round() / 100.0
}

impl DesktopSettings {
    /// Settings that depend on the tray are off without it.
    pub fn normalized(mut self) -> Self {
        self.zoom = clamp_zoom(self.zoom);
        if !self.show_tray {
            self.close_to_tray = false;
            self.start_hidden = false;
        }
        self
    }

    /// Reads the saved file, tolerating a missing, partial or broken one.
    pub fn parse(text: &str) -> Self {
        serde_json::from_str::<Self>(text)
            .unwrap_or_default()
            .normalized()
    }

    /// The file's contents (the login item is the OS's).
    pub fn to_file(&self) -> String {
        let mut s = self.clone();
        s.launch_at_login = false;
        serde_json::to_string_pretty(&s).unwrap_or_default()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum CloseAction {
    Hide,
    Close,
}

/// Only the main window goes to the tray; pop-outs always close.
pub fn close_action(s: &DesktopSettings, label: &str) -> CloseAction {
    if label == "main" && s.show_tray && s.close_to_tray {
        CloseAction::Hide
    } else {
        CloseAction::Close
    }
}

/// Whether this launch should start hidden in the tray.
pub fn start_hidden(s: &DesktopSettings, args: &[String]) -> bool {
    s.show_tray && s.start_hidden && args.iter().any(|a| a == AUTOSTART_ARG)
}

#[derive(Default)]
pub struct Desktop {
    settings: Mutex<DesktopSettings>,
}

fn settings_path<R: Runtime>(app: &AppHandle<R>) -> Option<PathBuf> {
    app.path().app_config_dir().ok().map(|d| d.join(FILE))
}

fn current<R: Runtime>(app: &AppHandle<R>) -> DesktopSettings {
    app.state::<Desktop>().settings.lock().unwrap().clone()
}

/// Loads the settings and puts up the tray; call in setup before windows open.
pub fn init<R: Runtime>(app: &AppHandle<R>) {
    let s = settings_path(app)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| DesktopSettings::parse(&t))
        .unwrap_or_default();
    *app.state::<Desktop>().settings.lock().unwrap() = s.clone();
    sync_tray(app, s.show_tray);
    log::info!(
        "desktop settings: tray={} close_to_tray={} zoom={}",
        s.show_tray,
        s.close_to_tray,
        s.zoom
    );
}

/// After the main window exists: hide it when launched at login into the tray.
pub fn after_main_window<R: Runtime>(app: &AppHandle<R>) {
    let args: Vec<String> = std::env::args().collect();
    if start_hidden(&current(app), &args) {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.hide();
        }
    }
}

/// Every new window takes the saved zoom.
pub fn on_window_created<R: Runtime>(window: &WebviewWindow<R>) {
    let zoom = current(window.app_handle()).zoom;
    if zoom != 1.0 {
        let _ = window.set_zoom(zoom);
    }
}

/// Close-to-tray: hides the main window instead of closing it.
pub fn on_window_event<R: Runtime>(window: &tauri::Window<R>, event: &WindowEvent) {
    if let WindowEvent::CloseRequested { api, .. } = event {
        if close_action(&current(window.app_handle()), window.label()) == CloseAction::Hide {
            api.prevent_close();
            let _ = window.hide();
        }
    }
}

/// Brings the main window to the front, or opens it again when it was closed while a pop-out kept
/// the app running. A new window takes the pending link, if there is one.
pub fn show_main<R: Runtime>(app: &AppHandle<R>) {
    // Before the first one opened, startup is about to do it.
    if reveal_main(app) || !crate::windows::main_window_opened() {
        return;
    }
    // Not from here: this runs in tray and event callbacks, where building a window can deadlock
    // on Windows.
    let app = app.clone();
    std::thread::spawn(move || {
        static OPENING: Mutex<()> = Mutex::new(());
        let _one = OPENING.lock().unwrap_or_else(|e| e.into_inner());
        // Two clicks in a row: the second finds the window the first one opened.
        if reveal_main(&app) {
            return;
        }
        if let Err(e) = crate::windows::create_main_window(&app) {
            log::warn!("main window: {e}");
        }
    });
}

/// False when there is no main window.
fn reveal_main<R: Runtime>(app: &AppHandle<R>) -> bool {
    let Some(w) = app.get_webview_window("main") else {
        return false;
    };
    let _ = w.show();
    let _ = w.unminimize();
    let _ = w.set_focus();
    true
}

fn sync_tray<R: Runtime>(app: &AppHandle<R>, show: bool) {
    let existing = app.tray_by_id(TRAY_ID);
    match (show, existing) {
        (true, Some(t)) => {
            let _ = t.set_visible(true);
        }
        (true, None) => {
            if let Err(e) = build_tray(app) {
                log::warn!("tray: {e}");
            }
        }
        (false, Some(_)) => {
            let _ = app.remove_tray_by_id(TRAY_ID);
        }
        (false, None) => {}
    }
}

fn build_tray<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "Show Frogg Next", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    let mut b = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("Frogg Next")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => show_main(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        b = b.icon(icon.clone());
    }
    b.build(app)?;
    Ok(())
}

#[tauri::command]
pub fn desktop_settings<R: Runtime>(app: AppHandle<R>) -> DesktopSettings {
    let mut s = current(&app);
    s.launch_at_login = app.autolaunch().is_enabled().unwrap_or(false);
    s
}

#[tauri::command]
pub fn desktop_set<R: Runtime>(
    app: AppHandle<R>,
    settings: DesktopSettings,
) -> Result<DesktopSettings, String> {
    let s = settings.normalized();
    let before = current(&app);
    let al = app.autolaunch();
    if al.is_enabled().unwrap_or(false) != s.launch_at_login {
        if s.launch_at_login {
            al.enable()
        } else {
            al.disable()
        }
        .map_err(|e| format!("launch at login: {e}"))?;
    }
    if before.show_tray != s.show_tray {
        sync_tray(&app, s.show_tray);
    }
    if before.zoom != s.zoom {
        for w in app.webview_windows().values() {
            let _ = w.set_zoom(s.zoom);
        }
    }
    *app.state::<Desktop>().settings.lock().unwrap() = s.clone();
    if let Some(path) = settings_path(&app) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(&path, s.to_file()).map_err(|e| e.to_string())?;
    }
    let mut out = s;
    out.launch_at_login = app.autolaunch().is_enabled().unwrap_or(false);
    Ok(out)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopInfo {
    version: String,
    os: String,
    os_version: String,
    arch: String,
    locale: Option<String>,
    webview: String,
    log_dir: Option<String>,
    data_dir: Option<String>,
    config_dir: Option<String>,
    downloads_dir: Option<String>,
    log_file: Option<String>,
}

fn path_str(p: tauri::Result<PathBuf>) -> Option<String> {
    p.ok().map(|p| p.to_string_lossy().into_owned())
}

#[tauri::command]
pub fn desktop_info<R: Runtime>(app: AppHandle<R>) -> DesktopInfo {
    let log_dir = app.path().app_log_dir();
    let log_file = log_dir
        .as_ref()
        .ok()
        .map(|d| d.join(format!("{}.log", app.package_info().name)))
        .filter(|f| f.exists())
        .map(|f| f.to_string_lossy().into_owned());
    DesktopInfo {
        version: app.package_info().version.to_string(),
        os: tauri_plugin_os::platform().to_string(),
        os_version: tauri_plugin_os::version().to_string(),
        arch: tauri_plugin_os::arch().to_string(),
        locale: tauri_plugin_os::locale(),
        webview: tauri::webview_version().unwrap_or_else(|_| "unknown".into()),
        log_dir: path_str(log_dir),
        data_dir: path_str(app.path().app_data_dir()),
        config_dir: path_str(app.path().app_config_dir()),
        downloads_dir: path_str(app.path().download_dir()),
        log_file,
    }
}

#[tauri::command]
pub fn desktop_open_folder<R: Runtime>(app: AppHandle<R>, which: String) -> Result<(), String> {
    let p = app.path();
    let dir = match which.as_str() {
        "logs" => p.app_log_dir(),
        "data" => p.app_data_dir(),
        "config" => p.app_config_dir(),
        "downloads" => p.download_dir(),
        _ => return Err(format!("unknown folder {which}")),
    }
    .map_err(|e| e.to_string())?;
    let _ = std::fs::create_dir_all(&dir);
    app.opener()
        .open_path(dir.to_string_lossy(), None::<&str>)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn desktop_reset_window<R: Runtime>(window: WebviewWindow<R>) -> Result<(), String> {
    let _ = window.unmaximize();
    window
        .set_size(tauri::LogicalSize::new(1440.0, 960.0))
        .map_err(|e| e.to_string())?;
    window.center().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn desktop_clear_webview_data<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    for w in app.webview_windows().values() {
        w.clear_all_browsing_data().map_err(|e| e.to_string())?;
    }
    log::info!("cleared webview data");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_is_clamped_and_rounded() {
        assert_eq!(clamp_zoom(1.234), 1.23);
        assert_eq!(clamp_zoom(0.1), ZOOM_MIN);
        assert_eq!(clamp_zoom(9.0), ZOOM_MAX);
        assert_eq!(clamp_zoom(f64::NAN), 1.0);
    }

    #[test]
    fn tray_options_need_the_tray() {
        let s = DesktopSettings {
            show_tray: false,
            close_to_tray: true,
            start_hidden: true,
            ..Default::default()
        }
        .normalized();
        assert!(!s.close_to_tray && !s.start_hidden);
    }

    #[test]
    fn parse_tolerates_bad_and_partial_files() {
        assert_eq!(DesktopSettings::parse("nope"), DesktopSettings::default());
        let s = DesktopSettings::parse(r#"{"closeToTray":true,"zoom":3}"#);
        assert!(s.close_to_tray && s.show_tray);
        assert_eq!(s.zoom, ZOOM_MAX);
    }

    #[test]
    fn file_round_trips_without_login_item() {
        let s = DesktopSettings {
            launch_at_login: true,
            zoom: 1.1,
            ..Default::default()
        };
        let back = DesktopSettings::parse(&s.to_file());
        assert!(!back.launch_at_login);
        assert_eq!(back.zoom, 1.1);
    }

    #[test]
    fn only_main_hides_to_tray() {
        let s = DesktopSettings {
            close_to_tray: true,
            ..Default::default()
        };
        assert_eq!(close_action(&s, "main"), CloseAction::Hide);
        assert_eq!(close_action(&s, "session-ab"), CloseAction::Close);
        assert_eq!(
            close_action(&DesktopSettings::default(), "main"),
            CloseAction::Close
        );
    }

    #[test]
    fn hidden_start_only_from_login_item() {
        let s = DesktopSettings {
            start_hidden: true,
            ..Default::default()
        };
        let login = vec!["frogg".to_owned(), AUTOSTART_ARG.to_owned()];
        assert!(start_hidden(&s, &login));
        assert!(!start_hidden(&s, &["frogg".to_owned()]));
        assert!(!start_hidden(&DesktopSettings::default(), &login));
    }
}
