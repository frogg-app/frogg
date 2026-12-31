//! Frogg Worker's status window on Linux: the page the Windows worker shows, in a window of its own
//! beside the icon. The worker starts it when its owner clicks the icon, writes its state to it, one
//! JSON object a line, and reads what was pressed, one word a line. It ends when it loses the focus
//! or the worker closes its input. It can do nothing by itself.
//!
//! Usage: frogg-worker-window <version> [<x> <y> of the click]
#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    if let Err(e) = linux::run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod place {
    pub const WIDTH: i32 = 360;
    pub const GAP: i32 = 12;

    /// A part of the screen: left, top, width and height.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Area(pub i32, pub i32, pub i32, pub i32);

    /// The height for a page that wants `wanted`. It scrolls when it needs more than there is.
    pub fn height(wanted: f64, free: Area) -> i32 {
        (wanted.ceil() as i32).clamp(120, (free.3 - 2 * GAP).clamp(120, 1000))
    }

    /// Where the window's corner goes: centred on the click, on the side with room, all of it
    /// inside `free`, the screen without its bars.
    pub fn corner(click: (i32, i32), height: i32, free: Area) -> (i32, i32) {
        let Area(left, top, w, h) = free;
        let y = if click.1 > top + h / 2 {
            click.1 - height - GAP
        } else {
            click.1 + GAP
        };
        let inside =
            |v: i32, from: i32, size: i32, own: i32| v.min(from + size - own - GAP).max(from + GAP);
        (
            inside(click.0 - WIDTH / 2, left, w, WIDTH),
            inside(y, top, h, height),
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn stays_beside_the_click_and_on_the_screen() {
            // A bar at the top, one at the foot, and a second screen to the right.
            let top = Area(0, 30, 1920, 1050);
            assert_eq!(corner((1000, 15), 600, top), (820, 42));
            assert_eq!(corner((1910, 15), 600, top), (1548, 42));
            let foot = Area(0, 0, 1920, 1040);
            assert_eq!(corner((1000, 1060), 600, foot), (820, 428));
            let second = Area(1920, 0, 1280, 800);
            assert_eq!(corner((1925, 790), 600, second), (1932, 178));
        }

        #[test]
        fn is_never_higher_than_the_screen() {
            let small = Area(0, 0, 1024, 600);
            assert_eq!(height(900.0, small), 576);
            assert_eq!(height(410.2, small), 411);
            assert_eq!(height(5.0, small), 120);
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use crate::place::{self, Area};
    use base64::Engine as _;
    use gtk::{gdk, glib, prelude::*};
    use std::{
        cell::Cell,
        io::{BufRead as _, Write as _},
        rc::Rc,
        time::{Duration, Instant},
    };
    use wry::{WebViewBuilder, WebViewBuilderExtUnix as _};

    type Error = Box<dyn std::error::Error>;

    const HOW_TO_PAIR: &str = "In Frogg, open Plugins, Frogg Workers, Install and copy the pairing link.\n\nThen press OK here.";
    /// Shown by then even if the page never says how tall it is.
    const PATIENCE: Duration = Duration::from_secs(2);

    /// The focus takes a moment to come back from a list of choices.
    const AWAY: Duration = Duration::from_millis(150);

    /// The Windows worker's page, without what only Windows has.
    fn html(version: &str) -> String {
        let logo = base64::engine::general_purpose::STANDARD
            .encode(include_bytes!("../../assets/logo-64.png"));
        include_str!("../../src/bin/frogg-worker/window.html")
            .replace("LOGO", &logo)
            .replace("vVERSION", &format!("v{version}"))
            .replace("Start with Windows", "Start with this PC")
            .replace(
                "</style>",
                concat!(
                    "#bare, #bareHint { display: none !important; }\n",
                    // WebKitGTK draws the desktop's own box, light behind this page's light text.
                    "select { appearance: none; padding-right: 22px; background: \
                     linear-gradient(45deg, transparent 50%, var(--muted) 50%) right 11px center / 4px 4px no-repeat, \
                     linear-gradient(-45deg, transparent 50%, var(--muted) 50%) right 7px center / 4px 4px no-repeat #292b33; }\n",
                    "</style>"
                ),
            )
    }

    fn tell(what: &str) {
        let mut out = std::io::stdout().lock();
        // The worker is gone when this fails, and then so is the reason for this window.
        if writeln!(out, "{what}").and_then(|()| out.flush()).is_err() {
            std::process::exit(0);
        }
    }

    fn message(over: &gtk::Window, text: &str, buttons: gtk::ButtonsType) -> bool {
        let dialog = gtk::MessageDialog::new(
            Some(over),
            gtk::DialogFlags::MODAL,
            gtk::MessageType::Info,
            buttons,
            text,
        );
        dialog.set_title("Frogg Worker");
        dialog.set_keep_above(true);
        let answer = dialog.run();
        dialog.close();
        answer == gtk::ResponseType::Ok
    }

    /// Asks for the link to be copied, then hands over what the clipboard holds.
    fn pair(over: &gtk::Window) {
        while message(over, HOW_TO_PAIR, gtk::ButtonsType::OkCancel) {
            let text = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).wait_for_text();
            let link = text.as_deref().map(str::trim).unwrap_or_default();
            if link.starts_with("frogg-worker://") && !link.contains(char::is_whitespace) {
                return tell(&format!("link:{link}"));
            }
            let what = "The clipboard doesn't hold a Frogg Worker pairing link. Copy all of it and try again.";
            message(over, what, gtk::ButtonsType::Ok);
        }
    }

    pub fn run() -> Result<(), Error> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let version = args.first().map_or("", String::as_str);
        let number = |i: usize| args.get(i).and_then(|n| n.parse::<i32>().ok());
        gtk::init()?;
        let display = gdk::Display::default().ok_or("no display")?;
        // Some status bars don't say where the click was, and send 0, 0.
        let click = match (number(1), number(2)) {
            (Some(x), Some(y)) if (x, y) != (0, 0) => Some((x, y)),
            _ => display
                .default_seat()
                .and_then(|s| s.pointer())
                .map(|p| p.position())
                .map(|(_, x, y)| (x, y)),
        };
        let monitor = click
            .and_then(|(x, y)| display.monitor_at_point(x, y))
            .or_else(|| display.primary_monitor())
            .or_else(|| display.monitor(0))
            .ok_or("no screen")?;
        let free = monitor.workarea();
        let free = Area(free.x(), free.y(), free.width(), free.height());
        let click = click.unwrap_or((free.0 + free.2, free.1));

        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_title("Frogg Worker");
        window.set_decorated(false);
        window.set_resizable(false);
        window.set_keep_above(true);
        window.set_skip_taskbar_hint(true);
        window.set_skip_pager_hint(true);
        window.set_type_hint(gdk::WindowTypeHint::Dialog);
        let area = gtk::Box::new(gtk::Orientation::Vertical, 0);
        area.set_size_request(place::WIDTH, 620);
        window.add(&area);

        let (said, says) = std::sync::mpsc::channel::<String>();
        let view = WebViewBuilder::new()
            .with_background_color((19, 20, 24, 255))
            .with_html(html(version))
            .with_devtools(false)
            .with_navigation_handler(|url| url.starts_with("about:") || url.starts_with("data:"))
            .with_ipc_handler(move |m| drop(said.send(m.into_body())))
            .build_gtk(&area)?;

        // From the worker: the state to draw. The window goes with it.
        let (send, states) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
            std::process::exit(0);
        });

        let shown = Rc::new(Cell::new(false));
        let asking = Rc::new(Cell::new(false));
        let fit = {
            let (window, area, shown) = (window.clone(), area.clone(), shown.clone());
            move |wanted: f64| {
                let height = place::height(wanted, free);
                area.set_size_request(place::WIDTH, height);
                window.resize(place::WIDTH, height);
                let (x, y) = place::corner(click, height, free);
                window.move_(x, y);
                if !shown.replace(true) {
                    window.show_all();
                    window.move_(x, y);
                    window.present_with_time(gtk::current_event_time());
                }
            }
        };
        window.connect_delete_event(|_, _| {
            gtk::main_quit();
            glib::Propagation::Proceed
        });
        glib::timeout_add_local_once(PATIENCE, {
            let (fit, shown) = (fit.clone(), shown.clone());
            move || {
                if !shown.get() {
                    fit(620.0);
                }
            }
        });
        // The page loads and runs before it is shown only once it has a window.
        area.show_all();
        window.realize();

        // When it lost the focus. None before it ever had it.
        let away = Cell::new(None::<Instant>);
        let had_focus = Cell::new(false);
        glib::timeout_add_local(Duration::from_millis(30), move || {
            // A list of choices or a dialog is a window of this program too, and takes the focus.
            let own = gtk::Window::list_toplevels()
                .iter()
                .any(|w| w.is_visible() && w.downcast_ref::<gtk::Window>() != Some(&window));
            if window.is_active() || own {
                had_focus.set(had_focus.get() || window.is_active());
                away.set(None);
            } else if had_focus.get() {
                let since = away.get().unwrap_or_else(Instant::now);
                away.set(Some(since));
                if since.elapsed() > AWAY {
                    gtk::main_quit();
                }
            }
            // Only the newest counts.
            if let Some(state) = states.try_iter().last() {
                let _ = view.evaluate_script(&format!("window.render && render({state})"));
            }
            // A dialog below runs this again while it is open.
            for m in says.try_iter() {
                if let Some(h) = m.strip_prefix("height:") {
                    if let Ok(h) = h.parse() {
                        fit(h);
                    }
                    continue;
                }
                match m.as_str() {
                    "close" => gtk::main_quit(),
                    "pair" if asking.get() => {}
                    "pair" => {
                        let (window, asking) = (window.clone(), asking.clone());
                        asking.set(true);
                        glib::idle_add_local_once(move || {
                            pair(&window);
                            window.present();
                            asking.set(false);
                        });
                    }
                    // Only plain words: a line break would make two of one.
                    m if m.contains('\n') => {}
                    m => tell(m),
                }
            }
            glib::ControlFlow::Continue
        });
        gtk::main();
        Ok(())
    }
}
