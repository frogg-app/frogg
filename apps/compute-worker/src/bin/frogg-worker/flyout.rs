//! The status window above the taskbar. A borderless web view on built-in HTML; it loads nothing
//! else and exists only while open, so it costs no memory the rest of the time.
use crate::{app::App, config, say};
use base64::Engine;
use std::time::{Duration, Instant};
use tao::{
    dpi::{LogicalSize, PhysicalPosition, PhysicalSize},
    event_loop::{EventLoopProxy, EventLoopWindowTarget},
    platform::windows::{WindowBuilderExtWindows, WindowExtWindows},
    window::{Window, WindowBuilder},
};
use tray_icon::Rect;
use windows_sys::Win32::{
    Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND},
    UI::WindowsAndMessaging::{GetAncestor, GetForegroundWindow, GA_ROOT},
};
use wry::{WebContext, WebView, WebViewBuilder};

const WIDTH: f64 = 360.0;
const GAP: f64 = 12.0;
const REFRESH: Duration = Duration::from_millis(1000);
/// Shown by then even if the page never says how tall it is.
const PATIENCE: Duration = Duration::from_secs(2);

pub struct Flyout {
    // Dropped in this order: the view before the window it lives in.
    view: WebView,
    window: Window,
    /// Unknown: the corner where Windows keeps its tray.
    icon: Option<Rect>,
    opened: Instant,
    drawn: Option<Instant>,
    visible: bool,
    had_focus: bool,
}

fn html() -> String {
    let logo = base64::engine::general_purpose::STANDARD
        .encode(include_bytes!("../../../assets/logo-64.png"));
    include_str!("window.html")
        .replace("LOGO", &logo)
        .replace("vVERSION", concat!("v", env!("CARGO_PKG_VERSION")))
}

impl Flyout {
    /// `icon` is where the tray icon is, in physical pixels, if Windows says.
    pub fn open(
        target: &EventLoopWindowTarget<String>,
        proxy: EventLoopProxy<String>,
        context: &mut WebContext,
        icon: Option<Rect>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let mut window = WindowBuilder::new()
            .with_title("Frogg Worker")
            .with_decorations(false)
            .with_resizable(false)
            .with_always_on_top(true)
            .with_visible(false)
            .with_skip_taskbar(true)
            .with_undecorated_shadow(true)
            .with_inner_size(LogicalSize::new(WIDTH, 620.0));
        if let Some(i) = &icon {
            // On the icon's screen from the start, so it gets that screen's scale.
            window = window.with_position(PhysicalPosition::new(i.position.x, i.position.y));
        }
        let window = window.build(target)?;
        let round = DWMWCP_ROUND;
        unsafe {
            DwmSetWindowAttribute(
                window.hwnd() as _,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                std::ptr::from_ref(&round).cast(),
                size_of_val(&round) as u32,
            )
        };
        let view = WebViewBuilder::new_with_web_context(context)
            .with_background_color((19, 20, 24, 255))
            .with_html(html())
            .with_devtools(false)
            .with_navigation_handler(|url| url.starts_with("about:") || url.starts_with("data:"))
            .with_ipc_handler(move |m| drop(proxy.send_event(m.into_body())))
            .build(&window)?;
        let opened = Instant::now();
        Ok(Self {
            view,
            window,
            icon,
            opened,
            drawn: None,
            visible: false,
            had_focus: false,
        })
    }

    /// Sizes the window to its content and puts it beside the icon, inside the screen.
    pub fn fit(&mut self, height: f64) {
        let scale = self.window.scale_factor();
        // Without the taskbar. The page scrolls when it needs more.
        let screen = self.window.current_monitor();
        let screen = screen.map_or(1000.0, |s| f64::from(s.size().height) / scale);
        let most = (screen - 48.0 - 2.0 * GAP).clamp(300.0, 1000.0);
        let size = PhysicalSize::new(WIDTH * scale, height.clamp(120.0, most) * scale);
        self.window.set_inner_size(size);
        let Some(screen) = self.window.current_monitor() else {
            return self.show();
        };
        let (gap, at, area) = (GAP * scale, screen.position(), screen.size());
        let (left, top) = (f64::from(at.x), f64::from(at.y));
        let (right, bottom) = (left + f64::from(area.width), top + f64::from(area.height));
        let icon = self.icon.unwrap_or(Rect {
            position: PhysicalPosition::new(right, bottom - 48.0 * scale),
            size: PhysicalSize::new(0, 0),
        });
        let (at, w, h) = (
            icon.position,
            f64::from(icon.size.width),
            f64::from(icon.size.height),
        );
        let above = at.y > top + f64::from(area.height) / 2.0;
        let y = if above {
            at.y - size.height - gap
        } else {
            at.y + h + gap
        };
        let x = at.x + w / 2.0 - size.width / 2.0;
        self.window.set_outer_position(PhysicalPosition::new(
            x.min(right - size.width - gap).max(left + gap),
            y.min(bottom - size.height - gap).max(top + gap),
        ));
        self.show();
    }

    fn show(&mut self) {
        if !self.visible {
            self.visible = true;
            self.window.set_visible(true);
            self.window.set_focus();
        }
    }

    pub fn redraw_soon(&mut self) {
        self.drawn = None;
    }

    /// Called often. Returns false once the person has moved on to something else.
    pub fn tick(&mut self, app: &App, autostart: impl Fn() -> bool) -> bool {
        if !self.visible && self.opened.elapsed() > PATIENCE {
            self.fit(620.0);
        }
        let front = unsafe { GetAncestor(GetForegroundWindow(), GA_ROOT) } as isize;
        let focused = front == self.window.hwnd() as isize;
        if self.visible && self.had_focus && !focused {
            return false;
        }
        self.had_focus |= focused;
        if self.drawn.map_or(true, |t| t.elapsed() >= REFRESH) {
            self.drawn = Some(Instant::now());
            let mut state = app.view();
            state["autostart"] = autostart().into();
            if let Err(e) = self
                .view
                .evaluate_script(&format!("window.render && render({state})"))
            {
                say!("status window: {e}");
            }
        }
        true
    }
}

pub fn context() -> WebContext {
    WebContext::new(Some(config::dir().join("webview")))
}

/// `set:inUseCpuPercent:50`, from the settings page.
pub fn setting(message: &str) -> Option<(&str, u32)> {
    let (key, n) = message.strip_prefix("set:")?.split_once(':')?;
    Some((key, n.parse().ok()?))
}
