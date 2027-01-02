//! The strip under the chat's header that says when what is below may not be the latest: the host
//! is not connected, the conversation is still loading, or loading it failed. Once a chat that was
//! cut off is live again it says so for a moment, then goes.

use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::components::{Ico, Icon};
use crate::i18n::{t, t_with};
use crate::state::connection::Link;
use crate::state::timeline::{self, Timeline};
use crate::state::Conn;

/// A state has to last this long to show, so quick syncs never flash the strip.
const SHOW_AFTER_MS: u64 = 400;
const OK_MS: u64 = 2_500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Strip {
    /// Dialling, or waiting to dial again.
    Connecting,
    /// Gave up until the user asks.
    Offline,
    /// Back in the app: seeing whether the connection survived.
    Checking,
    /// Connected; the latest messages are on their way.
    Loading,
    /// Connected, but the latest messages did not load.
    Failed,
    UpToDate,
}

impl Strip {
    /// Whether coming out of this state is worth an "up to date".
    fn cut_off(self) -> bool {
        matches!(self, Strip::Connecting | Strip::Offline | Strip::Failed)
    }

    fn class(self) -> &'static str {
        match self {
            Strip::Connecting | Strip::Offline | Strip::Failed => "sync-strip s-lost",
            Strip::Checking | Strip::Loading => "sync-strip",
            Strip::UpToDate => "sync-strip s-ok",
        }
    }
}

fn state(link: &Link, loading: bool, failed: bool) -> Option<Strip> {
    match link.conn {
        Conn::Offline if link.paused => Some(Strip::Offline),
        Conn::Offline | Conn::Connecting => Some(Strip::Connecting),
        Conn::Online if failed => Some(Strip::Failed),
        Conn::Online if link.checking => Some(Strip::Checking),
        Conn::Online if loading => Some(Strip::Loading),
        Conn::Online => None,
    }
}

#[component]
pub fn SyncStrip(host: String, tl: Timeline, agent_id: String) -> impl IntoView {
    let app = crate::state::get();
    let host = StoredValue::new(host);
    let agent = StoredValue::new(agent_id);
    let store = StoredValue::new(tl.clone());
    let now = {
        let tl = tl.clone();
        Memo::new(move |_| {
            let loading = tl.syncing.get() > 0 || !tl.loaded.get();
            state(
                &app.conn.link(&host.get_value()),
                loading,
                tl.error.with(Option::is_some),
            )
        })
    };
    let shown = RwSignal::new(None::<Strip>);
    // Each change drops the timers of the one before.
    let epoch = StoredValue::new(0u32);
    let was_cut_off = StoredValue::new(false);
    let after = move |ms: u64, mine: u32, f: Box<dyn Fn()>| {
        set_timeout(
            move || {
                if epoch.try_get_value() == Some(mine) {
                    f();
                }
            },
            Duration::from_millis(ms),
        );
    };
    Effect::new(move |_| {
        let next = now.get();
        epoch.update_value(|e| *e += 1);
        let mine = epoch.get_value();
        // The page says it at its top. This is no "up to date" yet: that comes with the return.
        if crate::state::guest_gone::gone().is_some() {
            shown.set(None);
            return;
        }
        let show = move || {
            if let Some(s) = next {
                if s.cut_off() {
                    was_cut_off.set_value(true);
                }
                shown.set(next);
            } else if was_cut_off.get_value() {
                was_cut_off.set_value(false);
                shown.set(Some(Strip::UpToDate));
                after(OK_MS, mine, Box::new(move || shown.set(None)));
            } else {
                shown.set(None);
            }
        };
        // Already up: its words follow at once. Going away waits, as connecting and loading have
        // a moment between them.
        if next.is_some() && shown.get_untracked().is_some_and(|s| s != Strip::UpToDate) {
            show();
        } else {
            after(SHOW_AFTER_MS, mine, Box::new(show));
        }
    });
    let retry = move |_| {
        let host = host.get_value();
        if now.get_untracked() != Some(Strip::Failed) {
            app.conn.retry_now(&host);
        } else if let Some(c) = app.conn.client_of(&host) {
            let tl = store.get_value();
            tl.error.set(None);
            spawn_local(timeline::open(c, tl, agent.get_value()));
        }
    };
    let text = move |s: Strip| {
        let name = app
            .hosts
            .find(&host.get_value())
            .map(|h| h.name)
            .unwrap_or_else(|| "host".into());
        let with = |k: &'static str| t_with(k, &[("host", &name)]);
        let any = store.with_value(|tl| tl.rows.with(|r| !r.is_empty()));
        match s {
            Strip::Connecting if any => with("chat.sync.connecting_old"),
            Strip::Connecting => with("chat.sync.connecting"),
            Strip::Offline => with("chat.sync.offline"),
            Strip::Checking => with("chat.sync.checking"),
            Strip::Loading => t("chat.sync.loading").to_owned(),
            Strip::Failed => t("chat.sync.failed").to_owned(),
            Strip::UpToDate => t("chat.sync.ok").to_owned(),
        }
    };
    view! {
        // The live region stays mounted, so screen readers hear it change.
        <div role="status">
            {move || shown.get().map(|s| view! {
                <div class=s.class()>
                    <Icon
                        ico=match s {
                            Strip::Connecting | Strip::Offline | Strip::Failed => Ico::WifiOff,
                            Strip::Checking | Strip::Loading => Ico::RefreshCw,
                            Strip::UpToDate => Ico::Check,
                        }
                        size=14.0
                    />
                    <span class="sync-strip-t">{move || text(s)}</span>
                    {s.cut_off().then(|| view! {
                        <button class="sync-strip-retry" on:click=retry>{move || t("chat.sync.retry")}</button>
                    })}
                </div>
            })}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(conn: Conn) -> Link {
        Link {
            conn,
            ..Link::default()
        }
    }

    #[test]
    fn a_live_chat_says_nothing() {
        assert_eq!(state(&link(Conn::Online), false, false), None);
    }

    #[test]
    fn a_lost_connection_wins_over_loading() {
        for conn in [Conn::Connecting, Conn::Offline] {
            assert_eq!(state(&link(conn), true, true), Some(Strip::Connecting));
        }
        let gave_up = Link {
            paused: true,
            ..link(Conn::Offline)
        };
        assert_eq!(state(&gave_up, true, false), Some(Strip::Offline));
    }

    #[test]
    fn online_is_not_up_to_date_yet() {
        let on = link(Conn::Online);
        assert_eq!(state(&on, true, false), Some(Strip::Loading));
        assert_eq!(state(&on, true, true), Some(Strip::Failed));
        let checking = Link {
            checking: true,
            ..on
        };
        assert_eq!(state(&checking, false, false), Some(Strip::Checking));
    }
}
