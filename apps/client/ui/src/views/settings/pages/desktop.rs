//! "Desktop app" page (#137): settings and diagnostics only the desktop shell has. Listed only
//! in the desktop shell (`super::super::visible`); the web and Android never see it.

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::components::{Button, ButtonKind, Ico, Select, SelectOption};
use crate::native::{self, desktop as nd};
use crate::views::settings::kit::*;

fn screen() -> Option<(f64, f64, f64)> {
    let w = web_sys::window()?;
    let s = js_sys::Reflect::get(&w, &"screen".into()).ok()?;
    let num = |k: &str| {
        js_sys::Reflect::get(&s, &k.into())
            .ok()
            .and_then(|v| v.as_f64())
    };
    Some((num("width")?, num("height")?, w.device_pixel_ratio()))
}

#[component]
pub fn DesktopApp() -> impl IntoView {
    let app = crate::state::get();
    let settings = RwSignal::new(None::<nd::DesktopSettings>);
    let info = RwSignal::new(None::<nd::DesktopInfo>);
    let error = RwSignal::new(None::<String>);
    let flash = RwSignal::new(None::<String>);
    let gpu = nd::gpu_renderer();
    let gpu_text = gpu
        .clone()
        .map(|(v, r)| {
            let r = if r.is_empty() {
                "unknown renderer".into()
            } else {
                r
            };
            if v.is_empty() {
                r
            } else {
                format!("{r} · {v}")
            }
        })
        .unwrap_or_else(|| "WebGL unavailable: software rendering or disabled".into());
    let (graphics, graphics_tint, graphics_hint) = match nd::is_software(gpu.as_ref()) {
        Some(true) => (
            "Software rendering",
            "amber",
            "The CPU draws this app, so animations are costly and start turned off (Appearance › Motion). A graphics driver or hardware acceleration would help.",
        ),
        Some(false) => ("Hardware accelerated", "mint", "The GPU draws this app"),
        None => ("Unknown", "muted", "The webview doesn't say what draws this app"),
    };
    let gpu = StoredValue::new(gpu);

    spawn_local(async move {
        match nd::settings().await {
            Ok(s) => settings.set(Some(s)),
            Err(e) => error.set(Some(e)),
        }
        if let Ok(i) = nd::info().await {
            info.set(Some(i));
        }
    });

    let save = move |f: Box<dyn FnOnce(&mut nd::DesktopSettings)>| {
        let Some(mut next) = settings.get_untracked() else {
            return;
        };
        f(&mut next);
        spawn_local(async move {
            match nd::set(&next).await {
                Ok(kept) => {
                    settings.set(Some(kept));
                    error.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };
    let flag = move |get: fn(&nd::DesktopSettings) -> bool| {
        Signal::derive(move || settings.with(|s| s.as_ref().is_some_and(get)))
    };
    let toggle = move |set: fn(&mut nd::DesktopSettings, bool)| {
        Callback::new(move |v: bool| save(Box::new(move |s| set(s, v))))
    };
    let no_tray =
        Signal::derive(move || !settings.with(|s| s.as_ref().is_some_and(|s| s.show_tray)));
    let loading = Signal::derive(move || settings.with(Option::is_none));

    let folder = move |which: &'static str| {
        Callback::new(move |_| {
            spawn_local(async move {
                if let Err(e) = nd::open_folder(which).await {
                    error.set(Some(e));
                }
            })
        })
    };
    let path = move |get: fn(&nd::DesktopInfo) -> Option<String>| {
        Signal::derive(move || {
            info.with(|i| i.as_ref().and_then(get))
                .unwrap_or_else(|| "…".into())
        })
    };
    let report = move || {
        let i = info.get_untracked().unwrap_or_default();
        let s = settings.get_untracked().unwrap_or_default();
        let ua = web_sys::window()
            .and_then(|w| w.navigator().user_agent().ok())
            .unwrap_or_default();
        let host = app.conn.active_link().server_name;
        nd::report_text(&nd::Report {
            info: &i,
            settings: &s,
            gpu: gpu.get_value(),
            user_agent: &ua,
            screen: screen(),
            host: host.as_deref(),
        })
    };
    let show_flash = move |m: &str| {
        flash.set(Some(m.to_owned()));
        set_timeout(
            move || {
                let _ = flash.try_set(None);
            },
            std::time::Duration::from_secs(3),
        );
    };

    view! {
        <Section title="Startup & tray">
            <Row label="Launch at login" hint="Start Frogg Next when you sign in to this computer">
                <Toggle value=flag(|s| s.launch_at_login) disabled=loading on_change=toggle(|s, v| s.launch_at_login = v) label="Launch at login" />
            </Row>
            <Row label="Show in the system tray" hint="A tray icon to reopen or quit the app">
                <Toggle value=flag(|s| s.show_tray) disabled=loading on_change=toggle(|s, v| s.show_tray = v) label="Show in the system tray" />
            </Row>
            <Row label="Closing the window keeps Frogg running" hint="Hides the main window to the tray; quit from the tray menu. Needs the tray.">
                <Toggle value=flag(|s| s.close_to_tray) disabled=Signal::derive(move || loading.get() || no_tray.get()) on_change=toggle(|s, v| s.close_to_tray = v) label="Close to tray" />
            </Row>
            <Row label="Start hidden at login" hint="When launched at login, stay in the tray until opened. Needs the tray.">
                <Toggle value=flag(|s| s.start_hidden) disabled=Signal::derive(move || loading.get() || no_tray.get()) on_change=toggle(|s, v| s.start_hidden = v) label="Start hidden at login" />
            </Row>
        </Section>
        <Section title="Window">
            <Row label="Zoom" hint="Scales the whole interface in every window">
                <Select
                    options=nd::ZOOM_STEPS.iter().map(|p| SelectOption::new(p.to_string(), format!("{p}%"))).collect()
                    value=Signal::derive(move || settings.with(|s| nd::zoom_step(s.as_ref().map_or(1.0, |s| s.zoom)).to_string()))
                    on_change=Callback::new(move |v: String| {
                        if let Ok(p) = v.parse::<f64>() {
                            save(Box::new(move |s| s.zoom = p / 100.0));
                        }
                    })
                    chip=true
                />
            </Row>
            <Row label="Window size and position" hint="Size and position are remembered between launches">
                <Button label="Reset" icon=Ico::RotateCcw on_press=Callback::new(move |_| spawn_local(async move {
                    if let Err(e) = nd::reset_window().await { error.set(Some(e)); }
                })) />
            </Row>
        </Section>
        <Section title="Notifications & files">
            <Row label="Notification permission" hint="Asks the system if it hasn't been decided, then sends a test">
                <Button label="Send test" icon=Ico::Bell on_press=Callback::new(move |_| spawn_local(async move {
                    if native::notify_permission().await {
                        native::notify_with("Frogg Next", Some("Notifications work."), true);
                    } else {
                        error.set(Some("Notifications are blocked. Allow Frogg Next in the system notification settings.".into()));
                    }
                })) />
            </Row>
            <Row label="Downloads folder" hint=path(|i| i.downloads_dir.clone())>
                <Button label="Open" on_press=folder("downloads") />
            </Row>
        </Section>
        <Section title="Logs & data">
            <Row label="Logs" hint=path(|i| i.log_dir.clone())>
                <Button label="Open folder" on_press=folder("logs") />
            </Row>
            <Row label="App data" hint=path(|i| i.data_dir.clone())>
                <Button label="Open folder" on_press=folder("data") />
            </Row>
            <Row label="Settings files" hint=path(|i| i.config_dir.clone())>
                <Button label="Open folder" on_press=folder("config") />
            </Row>
            <Row label="Clear webview data" hint="Removes cached pages and storage, including saved hosts and device preferences on this computer, then reloads">
                <Confirm label="Clear…" confirm="Clear and reload" on_confirm=Callback::new(move |_| spawn_local(async move {
                    match nd::clear_webview_data().await {
                        Ok(()) => {
                            if let Some(w) = web_sys::window() {
                                let _ = w.location().reload();
                            }
                        }
                        Err(e) => error.set(Some(e)),
                    }
                })) />
            </Row>
        </Section>
        <Section title="Diagnostics">
            <Row label="Version" hint=Signal::derive(move || info.with(|i| i.as_ref().map(|i| format!("{} · {} {} ({})", i.version, i.os, i.os_version, i.arch))).unwrap_or_else(|| "…".into()))>
                <Value text="Frogg Next" />
            </Row>
            <Row label="Webview" hint=Signal::derive(move || info.with(|i| i.as_ref().map(|i| i.webview.clone())).unwrap_or_else(|| "…".into())) />
            <Row label="Graphics" hint=graphics_hint><Pill text=graphics tint=graphics_tint /></Row>
            <Row label="GPU & renderer" hint=gpu_text />
            <Row label="Diagnostics report" hint="Versions, GPU, settings and folders; no secrets or chat content">
                <Acts>
                    <Button label="Copy" icon=Ico::Copy kind=ButtonKind::Primary on_press=Callback::new(move |_| {
                        let text = report();
                        spawn_local(async move {
                            match native::clipboard_write(&text).await {
                                Ok(()) => show_flash("Diagnostics copied"),
                                Err(e) => error.set(Some(e)),
                            }
                        });
                    }) />
                    <Button label="Save…" on_press=Callback::new(move |_| {
                        let text = report();
                        spawn_local(async move {
                            match native::save_text("frogg-diagnostics.txt", &text).await {
                                Ok(true) => show_flash("Diagnostics saved"),
                                Ok(false) => {}
                                Err(e) => error.set(Some(e)),
                            }
                        });
                    }) />
                </Acts>
            </Row>
        </Section>
        {move || flash.get().map(|m| view! { <Note>{m}</Note> })}
        <ErrorLine text=error />
    }
}
