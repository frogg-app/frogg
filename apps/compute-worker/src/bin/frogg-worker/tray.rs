//! Windows tray icon: status at a glance, pause, pairing and settings.
use crate::{
    app::{App, Look},
    config,
    flyout::{self, Flyout},
    say,
};
use std::{
    io,
    sync::Arc,
    time::{Duration, Instant},
};
use tao::{
    event::{Event, StartCause},
    event_loop::{ControlFlow, EventLoopBuilder},
};
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS},
    System::{
        Registry::{
            RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ,
            RRF_RT_REG_SZ,
        },
        Threading::CreateMutexW,
    },
    UI::WindowsAndMessaging::{
        MessageBoxW, IDOK, MB_ICONERROR, MB_ICONINFORMATION, MB_OKCANCEL, MB_SETFOREGROUND,
    },
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "Frogg Worker";
const HOW_TO_PAIR: &str = "In Frogg, open Plugins, Frogg Workers, Panels & commands and copy the pairing link.\n\nThen press OK here.";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn message(text: &str, flags: u32) -> bool {
    let (t, c) = (wide(text), wide("Frogg Worker"));
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            t.as_ptr(),
            c.as_ptr(),
            flags | MB_SETFOREGROUND,
        ) == IDOK
    }
}

pub fn fatal(text: &str) {
    message(text, MB_ICONERROR);
}

/// The mutex lives as long as the process that made it, and any other that keeps it open.
pub fn only_one() -> bool {
    unsafe {
        let mutex = CreateMutexW(std::ptr::null(), 0, wide(r"Local\FroggWorker").as_ptr());
        let taken = GetLastError() == ERROR_ALREADY_EXISTS;
        if taken {
            CloseHandle(mutex);
        }
        !taken
    }
}

/// When a worker starts with Windows, it is the copy opened last, not one an update left behind.
pub fn keep_autostart() -> io::Result<()> {
    if starts_with_windows() {
        start_with_windows(true)?;
    }
    Ok(())
}

fn starts_with_windows() -> bool {
    let (k, n) = (wide(RUN_KEY), wide(RUN_NAME));
    let null = std::ptr::null_mut::<u32>();
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            n.as_ptr(),
            RRF_RT_REG_SZ,
            null.cast(),
            null.cast(),
            null.cast(),
        ) == 0
    }
}

fn start_with_windows(on: bool) -> io::Result<()> {
    let (k, n) = (wide(RUN_KEY), wide(RUN_NAME));
    let code = unsafe {
        if on {
            let v = wide(&format!(
                "\"{}\" --quiet",
                std::env::current_exe()?.display()
            ));
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                n.as_ptr(),
                REG_SZ,
                v.as_ptr().cast(),
                (v.len() * 2) as u32,
            )
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr())
        }
    };
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

/// Frogg's logo, with a dot for what the worker is doing. Grey when it can't take work.
fn icon(look: Look) -> Icon {
    let decoder = png::Decoder::new(io::Cursor::new(include_bytes!(
        "../../../assets/logo-32.png"
    )));
    let mut reader = decoder.read_info().expect("valid logo");
    let mut px = vec![0; reader.output_buffer_size().expect("small logo")];
    let size = reader.next_frame(&mut px).expect("valid logo");
    let dot = match look {
        Look::Off => None,
        Look::Ready => None,
        Look::Attention => Some([229, 178, 84]),
        Look::Working => Some([111, 207, 135]),
    };
    for (i, p) in px.chunks_exact_mut(4).enumerate() {
        if look == Look::Off {
            let grey = (u32::from(p[0]) * 3 + u32::from(p[1]) * 6 + u32::from(p[2])) / 10;
            p[..3].fill((grey / 2 + 85) as u8);
        }
        let Some(colour) = dot else { continue };
        let (x, y) = (
            (i as u32 % size.width) as f32,
            (i as u32 / size.width) as f32,
        );
        let away = ((x - 24.5).powi(2) + (y - 7.0).powi(2)).sqrt();
        if away < 8.5 {
            // A clear ring keeps the dot apart from the logo. The frog has the corner below.
            p[3] = ((8.5 - away)
                .min(1.0)
                .mul_add(-f32::from(p[3]), f32::from(p[3]))) as u8;
        }
        if away < 6.5 {
            p[..3].copy_from_slice(&colour);
            p[3] = ((6.5 - away).min(1.0) * 255.0) as u8;
        }
    }
    Icon::from_rgba(px, size.width, size.height).expect("valid icon")
}

fn pair(app: &App) {
    while message(HOW_TO_PAIR, MB_OKCANCEL | MB_ICONINFORMATION) {
        let link = arboard::Clipboard::new()
            .and_then(|mut c| c.get_text())
            .unwrap_or_default();
        match app.pair(&link) {
            Ok(true) => return say!("paired"),
            Ok(false) => fatal("The clipboard doesn't hold a Frogg Worker pairing link. Copy all of it and try again."),
            Err(e) => return fatal(&format!("Couldn't save the pairing: {e}")),
        }
    }
}

fn open(file: &str) {
    if let Err(e) = std::process::Command::new("notepad.exe")
        .arg(config::dir().join(file))
        .spawn()
    {
        fatal(&format!("Couldn't open {file}: {e}"));
    }
}

pub fn run(app: Arc<App>) -> io::Result<()> {
    let err = |e: &dyn std::fmt::Display| io::Error::other(format!("tray icon: {e}"));
    let events = EventLoopBuilder::<String>::with_user_event().build();
    let proxy = events.create_proxy();
    // Only shown when the window can't open: the same choices without it.
    let status = MenuItem::new("Starting", false, None);
    let item = |id: &str, text: &str| MenuItem::with_id(id, text, true, None);
    let pause = item("pause", "Pause");
    let line = PredefinedMenuItem::separator;
    let menu = Menu::with_items(&[
        &status,
        &line(),
        &pause,
        &item("pair", "Pair with Frogg…"),
        &item("log", "Job log"),
        &line(),
        &item("quit", "Quit"),
    ])
    .map_err(|e| err(&e))?;
    let (menu_events, clicks) = (MenuEvent::receiver(), TrayIconEvent::receiver());
    let mut tray = None;
    let mut shown = None;
    let mut web = flyout::context();
    let mut window: Option<Flyout> = None;
    let mut closed = Instant::now();
    // Started by hand: show the window. Windows starts it with `--quiet`.
    let mut greet = !std::env::args().any(|a| a == "--quiet");
    events.run(move |event, target, flow| {
        let mut todo = Vec::new();
        match event {
            Event::NewEvents(StartCause::Init) => {
                let built = TrayIconBuilder::new()
                    .with_menu(Box::new(menu.clone()))
                    .with_menu_on_left_click(false)
                    .with_menu_on_right_click(false)
                    .with_icon(icon(Look::Off))
                    .with_tooltip("Frogg Worker")
                    .build();
                match built {
                    Ok(t) => tray = Some(t),
                    Err(e) => {
                        fatal(&err(&e).to_string());
                        app.quit();
                    }
                }
            }
            Event::UserEvent(m) => todo.push(m),
            _ => {}
        }
        todo.extend(menu_events.try_iter().map(|e| e.id.0));
        for click in clicks.try_iter() {
            let TrayIconEvent::Click {
                button: MouseButton::Left | MouseButton::Right,
                button_state: MouseButtonState::Up,
                rect,
                ..
            } = click
            else {
                continue;
            };
            // The click that closed the window by taking its focus must not open it again.
            if window.take().is_some() || closed.elapsed() < Duration::from_millis(400) {
                closed = Instant::now();
                continue;
            }
            match Flyout::open(target, proxy.clone(), &mut web, Some(rect)) {
                Ok(w) => window = Some(w),
                Err(e) => {
                    say!("status window: {e}");
                    if let Some(t) = &tray {
                        t.show_menu();
                    }
                }
            }
        }
        if greet && tray.is_some() {
            greet = false;
            let rect = tray.as_ref().and_then(|t: &TrayIcon| t.rect());
            match Flyout::open(target, proxy.clone(), &mut web, rect) {
                Ok(w) => window = Some(w),
                Err(e) => {
                    say!("status window: {e}");
                    if !app.paired() {
                        todo.push("pair".into());
                    }
                }
            }
        }
        for m in todo {
            match m.as_str() {
                "ready" => {}
                "close" => window = None,
                "pause" => app.toggle_pause(),
                "pair" => {
                    window = None;
                    // Off this thread, so the icon keeps working behind the message.
                    let a = app.clone();
                    std::thread::spawn(move || pair(&a));
                }
                "log" => open("worker.log"),
                "autostart" => {
                    if let Err(e) = start_with_windows(!starts_with_windows()) {
                        fatal(&format!("Couldn't change that: {e}"));
                    }
                }
                "sandbox" => crate::feature::turn_on(),
                "bare" => {
                    if let Err(e) = app.toggle_sandbox() {
                        fatal(&format!("Couldn't save that: {e}"));
                    }
                }
                "builds" => {
                    if let Err(e) = app.toggle_builds() {
                        fatal(&format!("Couldn't save that: {e}"));
                    }
                }
                "ci" => {
                    if let Err(e) = app.toggle_ci() {
                        fatal(&format!("Couldn't save that: {e}"));
                    }
                }
                "quit" => app.quit(),
                m => {
                    if let Some((key, value)) = flyout::setting(m) {
                        if let Err(e) = app.set(key, value) {
                            fatal(&format!("Couldn't save that: {e}"));
                        }
                    } else if let Some(h) = m.strip_prefix("height:").and_then(|h| h.parse().ok()) {
                        if let Some(w) = &mut window {
                            w.fit(h);
                        }
                        continue;
                    }
                }
            }
            if let Some(w) = &mut window {
                w.redraw_soon();
            }
        }
        if window
            .as_mut()
            .is_some_and(|w| !w.tick(&app, starts_with_windows))
        {
            window = None;
            closed = Instant::now();
        }
        let now = app.status();
        if let Some(t) = tray.as_ref().filter(|_| shown.as_ref() != Some(&now)) {
            status.set_text(&now.1);
            pause.set_text(if app.paused() { "Resume" } else { "Pause" });
            let _ = t.set_tooltip(Some(format!("Frogg Worker\n{}", now.1)));
            let _ = t.set_icon(Some(icon(now.0)));
            say!("status: {}", now.1);
            shown = Some(now);
        }
        let wait = if window.is_some() { 80 } else { 300 };
        *flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(wait));
    })
}
