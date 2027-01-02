//! Linux: the icon in the status bar, with what the worker is doing and the choices its owner makes most.
//! It speaks StatusNotifierItem, which KDE, Ubuntu's GNOME and most other desktops show. GNOME elsewhere
//! needs the AppIndicator extension. Without a desktop nothing is shown, and the worker runs the same.
use crate::{
    app::{App, Look},
    icon,
    panel::{self, Panel},
    say,
};
use ksni::{
    blocking::{Handle, TrayMethods},
    menu::{CheckmarkItem, StandardItem},
    MenuItem, OfflineReason, Status, ToolTip, Tray,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const RETRY: Duration = Duration::from_secs(60);

/// What the menu shows. It changes only through [`Indicator::show`].
#[derive(Clone, PartialEq)]
struct Now {
    look: Look,
    text: String,
    paused: bool,
    builds: bool,
    ci: bool,
}

struct Item {
    app: Arc<App>,
    now: Now,
    panel: Panel,
}

pub struct Indicator {
    app: Arc<App>,
    tray: Option<Handle<Item>>,
    shown: Option<Now>,
    tried: Option<Instant>,
}

impl Indicator {
    pub fn new(app: Arc<App>) -> Self {
        Indicator {
            app,
            tray: None,
            shown: None,
            tried: None,
        }
    }

    /// Called often; does something only when there is something new.
    pub fn show(&mut self, look: Look, text: &str) {
        let (builds, ci) = self.app.takes();
        let now = Now {
            look,
            text: text.into(),
            paused: self.app.paused(),
            builds,
            ci,
        };
        match &self.tray {
            Some(tray) if self.shown.as_ref() != Some(&now) => {
                let new = now.clone();
                // None once its connection is gone, for example with the owner's session.
                if tray.update(move |item| item.now = new).is_none() {
                    self.tray = None;
                }
                self.shown = Some(now);
            }
            Some(_) => {}
            None if self.tried.is_some_and(|t| t.elapsed() < RETRY) => {}
            None => {
                let first = self.tried.replace(Instant::now()).is_none();
                let item = Item {
                    app: self.app.clone(),
                    now: now.clone(),
                    panel: Panel::new(self.app.clone()),
                };
                // The service starts before the desktop does: the icon comes when a status bar does.
                // It goes by its connection's own name. The usual one is made from the process ID, which
                // an update keeps, and GNOME then takes the new icon for the old one and drops both.
                match item
                    .assume_sni_available(true)
                    .disable_dbus_name(true)
                    .spawn()
                {
                    Ok(tray) => {
                        self.tray = Some(tray);
                        self.shown = Some(now);
                    }
                    Err(e) if first => say!("no icon in the status bar: {e}"),
                    Err(_) => {}
                }
            }
        }
    }
}

fn saved(done: std::io::Result<()>) {
    if let Err(e) = done {
        say!("couldn't save that: {e}");
    }
}

impl Tray for Item {
    /// The menu is for the other button, and for desktops that only have a menu.
    const MENU_ON_ACTIVATE: bool = false;

    fn activate(&mut self, x: i32, y: i32) {
        self.panel.toggle(x, y);
    }

    fn id(&self) -> String {
        "frogg-worker".into()
    }

    fn title(&self) -> String {
        "Frogg Worker".into()
    }

    fn status(&self) -> Status {
        match self.now.look {
            Look::Attention => Status::NeedsAttention,
            _ => Status::Active,
        }
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let (mut data, width, height) = icon::rgba(self.now.look);
        // ARGB, in network order.
        data.chunks_exact_mut(4).for_each(|p| p.rotate_right(1));
        vec![ksni::Icon {
            width: width as i32,
            height: height as i32,
            data,
        }]
    }

    /// Shown in place of the icon while it needs attention, and empty by default.
    fn attention_icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icon_pixmap()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "Frogg Worker".into(),
            description: self.now.text.clone(),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let item = |label: &str, activate: fn(&mut Self)| {
            MenuItem::from(StandardItem {
                label: label.into(),
                activate: Box::new(activate),
                ..Default::default()
            })
        };
        let check = |label: &str, checked: bool, activate: fn(&mut Self)| {
            MenuItem::from(CheckmarkItem {
                label: label.into(),
                checked,
                activate: Box::new(activate),
                ..Default::default()
            })
        };
        let pause = if self.now.paused { "Resume" } else { "Pause" };
        vec![
            StandardItem {
                // An underscore would mark the next letter as a shortcut.
                label: self.now.text.replace('_', "__"),
                enabled: false,
                ..Default::default()
            }
            .into(),
            item("Open Frogg Worker", |t| t.panel.toggle(0, 0)),
            MenuItem::Separator,
            item(pause, |t| t.app.toggle_pause()),
            check("Take build jobs", self.now.builds, |t| {
                saved(t.app.toggle_builds());
            }),
            check("Take CI jobs", self.now.ci, |t| saved(t.app.toggle_ci())),
            item("Job log", |_| panel::open_log()),
            MenuItem::Separator,
            item("Quit", |t| t.app.quit()),
        ]
    }

    /// Stays ready for the next status bar.
    fn watcher_offline(&self, _: OfflineReason) -> bool {
        true
    }
}
