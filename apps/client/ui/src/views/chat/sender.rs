//! Who sent each user message (mockup 03, "me vs others"): my messages sit right, other people's
//! left with an avatar and name, and a device chip closes each run of messages from one sender on
//! one device; it turns amber when the message came from my other device. At phone width the chip
//! shrinks to a glyph and a long press opens the full sender, device and time.
//!
//! The daemon stamps `sender` on a user_message row (`features.messageSender`); rows without one
//! (older daemons, provider history, relayed agents) keep the plain bubble. A prompt a trusted
//! bridge relayed for someone outside Frogg carries `source` (`features.messageOnBehalfOf`) and
//! reads "<name> via Discord", with the source in place of a device.

use std::collections::HashMap;

use leptos::prelude::*;
use serde_json::Value;

use crate::components::{Ico, Icon, Sheet};
use crate::state::timeline::Row;

/// `sender.principalId` of every owner-role connection (the daemon's `OWNER_SENDER_PRINCIPAL`).
const OWNER: &str = "owner";
/// Hold this long on a bubble (phone) to open its details.
const LONG_PRESS_MS: i32 = 500;

/// A user_message row's `sender`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sender {
    pub principal_id: String,
    pub display_name: Option<String>,
    /// The profile name of the Frogg user the daemon attributed this to.
    pub user_name: Option<String>,
    pub client_key: String,
    pub client_type: Option<String>,
    pub device_name: Option<String>,
    pub platform: Option<String>,
    /// Where a bridge relayed the message from ("discord"); `None` for Frogg's own clients.
    pub source: Option<String>,
    /// The Frogg user the daemon attributed this to (user-profiles phase 2).
    pub user_id: Option<String>,
    /// Whether that attribution is verified (a bound device or a verified identifier).
    pub verified: bool,
}

impl Sender {
    pub fn of(item: &Value) -> Option<Self> {
        let s = item.get("sender")?;
        let text = |k: &str| {
            s.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        Some(Self {
            principal_id: text("principalId")?,
            display_name: text("displayName"),
            user_name: text("userName"),
            client_key: text("clientKey")?,
            client_type: text("clientType"),
            device_name: text("deviceName"),
            platform: text("platform"),
            // A plugin's message names the plugin as its source.
            source: s
                .pointer("/plugin/name")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| text("source")),
            user_id: text("userId"),
            verified: s.get("verified") == Some(&Value::Bool(true)),
        })
    }

    /// Consecutive messages with the same key share one header and one device chip.
    pub fn run_key(&self) -> String {
        format!("{}\u{0}{}", self.principal_id, self.client_key)
    }

    /// The relayed-from source's display name ("Discord"), when a bridge sent this.
    pub fn source_text(&self) -> Option<String> {
        let source = self.source.as_deref()?;
        Some(match source {
            "discord" => "Discord".to_owned(),
            other => {
                let mut c = other.chars();
                c.next()
                    .map(|f| f.to_uppercase().chain(c).collect())
                    .unwrap_or_default()
            }
        })
    }

    /// Who sent it, as the conversation shows it: "Alice via Discord" for a relayed message,
    /// else the person.
    pub fn from_text(&self) -> String {
        match self.source_text() {
            Some(source) => format!("{} via {source}", self.person()),
            None => self.person(),
        }
    }

    /// What the device is called: its name, else what it is. A relayed message names its source.
    pub fn device_text(&self) -> String {
        if let Some(source) = self.source_text() {
            return source;
        }
        if let Some(name) = &self.device_name {
            return name.clone();
        }
        match self.kind() {
            DeviceKind::Desktop => "Desktop",
            DeviceKind::Phone => "Phone",
            DeviceKind::Web => "Web",
            DeviceKind::Terminal => "Terminal",
            DeviceKind::Relayed => "Bridge",
            DeviceKind::Unknown => "Unknown device",
        }
        .to_owned()
    }

    pub fn kind(&self) -> DeviceKind {
        if self.source.is_some() {
            return DeviceKind::Relayed;
        }
        match self.platform.as_deref() {
            Some("desktop") => return DeviceKind::Desktop,
            Some("android" | "ios") => return DeviceKind::Phone,
            Some("web") => return DeviceKind::Web,
            Some("cli") => return DeviceKind::Terminal,
            _ => {}
        }
        match self.client_type.as_deref() {
            Some("mobile") => DeviceKind::Phone,
            Some("browser") => DeviceKind::Web,
            Some("cli" | "mcp") => DeviceKind::Terminal,
            _ => DeviceKind::Unknown,
        }
    }

    /// The person: their name, else their device's. A relayed author keeps the name they go by
    /// at the source.
    pub fn person(&self) -> String {
        let (first, second) = if self.source.is_some() {
            (&self.display_name, &self.user_name)
        } else {
            (&self.user_name, &self.display_name)
        };
        let named = first.as_ref().or(second.as_ref());
        if let Some(name) = named.or(self.device_name.as_ref()) {
            return name.clone();
        }
        if self.principal_id == OWNER {
            "Owner".to_owned()
        } else {
            "Someone".to_owned()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Desktop,
    Phone,
    Web,
    Terminal,
    /// Relayed by a bridge from outside Frogg (Discord).
    Relayed,
    Unknown,
}

impl DeviceKind {
    pub fn ico(self) -> Ico {
        match self {
            DeviceKind::Desktop | DeviceKind::Unknown => Ico::Monitor,
            DeviceKind::Phone => Ico::Smartphone,
            DeviceKind::Web => Ico::Globe,
            DeviceKind::Terminal => Ico::Terminal,
            DeviceKind::Relayed => Ico::MessageSquare,
        }
    }
}

/// How this connection's own messages are stamped (`server_info.callerPrincipalId` /
/// `callerClientKey`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Viewer {
    pub principal_id: Option<String>,
    pub client_key: Option<String>,
    /// My user id on this host (`profile.get`), once this device belongs to a user.
    pub user_id: Option<String>,
}

impl Viewer {
    pub fn from_server_info(info: &Value) -> Self {
        let text = |k: &str| info.get(k).and_then(Value::as_str).map(str::to_owned);
        Self {
            principal_id: text("callerPrincipalId"),
            client_key: text("callerClientKey"),
            user_id: None,
        }
    }

    pub fn with_user(mut self, user_id: Option<String>) -> Self {
        self.user_id = user_id;
        self
    }

    /// Mine from this device; mine from another device or a source (Discord) when the daemon
    /// verified it as my user; else by principal as before, or theirs.
    pub fn side(&self, s: &Sender) -> Side {
        let same_principal = self.principal_id.as_deref() == Some(s.principal_id.as_str());
        if same_principal && self.client_key.as_deref() == Some(s.client_key.as_str()) {
            return Side::MineHere;
        }
        let same_user = s.verified
            && s.user_id.is_some()
            && self.user_id.is_some()
            && s.user_id == self.user_id;
        if same_user {
            return Side::MineElsewhere;
        }
        if same_principal {
            Side::MineElsewhere
        } else {
            Side::Theirs
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Mine, from the device I'm holding.
    MineHere,
    /// Mine, from my other device: the chip goes amber.
    MineElsewhere,
    Theirs,
}

impl Side {
    pub fn mine(self) -> bool {
        self != Side::Theirs
    }

    /// Whether the message sits right: this device, or my verified user from another device or
    /// source. An unverified same-principal message from another device keeps to the left.
    pub fn right(self, s: &Sender) -> bool {
        match self {
            Side::MineHere => true,
            Side::MineElsewhere => s.verified && s.user_id.is_some(),
            Side::Theirs => false,
        }
    }
}

/// Where a message sits in its run of same-sender messages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunPos {
    pub first: bool,
    pub last: bool,
}

/// Run positions for rows given as (uid, run key); rows without a key break runs.
pub fn run_positions(keys: &[(u64, Option<String>)]) -> HashMap<u64, RunPos> {
    let mut out = HashMap::new();
    for (i, (uid, key)) in keys.iter().enumerate() {
        let Some(key) = key else { continue };
        let same = |j: Option<usize>| {
            j.and_then(|j| keys.get(j)).and_then(|(_, k)| k.as_ref()) == Some(key)
        };
        out.insert(
            *uid,
            RunPos {
                first: !same(i.checked_sub(1)),
                last: !same(Some(i + 1)),
            },
        );
    }
    out
}

/// [`run_positions`] over timeline rows. A row's kind and sender never change, so entries are
/// read untracked: streaming replies do not recompute this.
pub fn row_runs(rows: &[Row]) -> HashMap<u64, RunPos> {
    let keys: Vec<(u64, Option<String>)> = rows
        .iter()
        .map(|r| {
            let key = r.entry.with_untracked(|e| {
                (e.kind() == "user_message")
                    .then(|| Sender::of(&e.item).map(|s| s.run_key()))
                    .flatten()
            });
            (r.uid, key)
        })
        .collect();
    run_positions(&keys)
}

/// What the chat hands its rows: who is looking, and where each message sits in its run.
#[derive(Clone, Copy)]
pub struct SenderCtx {
    pub viewer: Memo<Option<Viewer>>,
    pub runs: Memo<HashMap<u64, RunPos>>,
    /// Some message in the chat came from someone other than the viewer.
    pub shared: Memo<bool>,
}

/// Whether any stamped user message is someone else's.
pub fn has_others(rows: &[Row], viewer: Option<&Viewer>) -> bool {
    let Some(v) = viewer else { return false };
    rows.iter().any(|r| {
        r.entry.with_untracked(|e| {
            e.kind() == "user_message"
                && Sender::of(&e.item).is_some_and(|s| v.side(&s) == Side::Theirs)
        })
    })
}

/// The viewer on the active host when it stamps senders. Keeps the last answer through a
/// reconnect so the timeline does not flip back to plain bubbles while offline.
pub fn viewer_memo() -> Memo<Option<Viewer>> {
    let app = crate::state::get();
    Memo::new(move |prev: Option<&Option<Viewer>>| {
        let _ = app.conn.active_link();
        let user = crate::state::profile::my_user_id();
        let now = app.conn.client().and_then(|c| c.server_info()).map(|info| {
            info.feature("messageSender")
                .then(|| Viewer::from_server_info(&info.raw).with_user(user))
        });
        match now {
            Some(v) => v,
            None => prev.cloned().flatten(),
        }
    })
}

/// The local day the chat is read on (`day_key`), so a time from yesterday gains its date at
/// midnight. Provided by the chat views; without it a label settles when it is built.
#[derive(Clone, Copy)]
pub struct Today(pub Memo<String>);

/// Provides [`Today`], checked once a minute.
pub fn provide_today() {
    let now = super::notices::use_now(Signal::stored(60_000));
    provide_context(Today(Memo::new(move |_| {
        day_key(&js_sys::Date::new(&now.get().into()))
    })));
}

fn day_key(d: &js_sys::Date) -> String {
    format!("{}-{}-{}", d.get_full_year(), d.get_month(), d.get_date())
}

fn local_date(iso: &str) -> Option<js_sys::Date> {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_str(iso));
    (!d.get_time().is_nan()).then_some(d)
}

/// "Thu 4 Dec" in the device's time zone.
fn day_text(d: &js_sys::Date) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!(
        "{} {} {}",
        DAYS[d.get_day() as usize % 7],
        d.get_date(),
        MONTHS[d.get_month() as usize % 12],
    )
}

/// "14:31" or "2:31 PM" (Settings → Chat → Time format), with seconds when given.
fn clock_text(h: u32, m: u32, s: Option<u32>, half_day: bool) -> String {
    let secs = s.map(|s| format!(":{s:02}")).unwrap_or_default();
    if !half_day {
        return format!("{h:02}:{m:02}{secs}");
    }
    let half = if h < 12 { "AM" } else { "PM" };
    let h = if h % 12 == 0 { 12 } else { h % 12 };
    format!("{h}:{m:02}{secs} {half}")
}

fn half_day() -> bool {
    crate::state::get().prefs.text("timeFormat") == "12"
}

/// "14:00–14:30" in the device's time zone, after the day when that isn't today.
pub(crate) fn span_text(start: f64, end: f64) -> String {
    let [from, to] = [start, end].map(|ms| js_sys::Date::new(&ms.into()));
    let time = |d: &js_sys::Date| clock_text(d.get_hours(), d.get_minutes(), None, half_day());
    let span = format!("{}–{}", time(&from), time(&to));
    if day_key(&from) == day_key(&js_sys::Date::new_0()) {
        return span;
    }
    format!("{}, {span}", day_text(&from))
}

/// "14:00" in the device's time zone, after the day when that isn't today.
pub(crate) fn moment_text(at: f64) -> String {
    let d = js_sys::Date::new(&at.into());
    let time = clock_text(d.get_hours(), d.get_minutes(), None, half_day());
    match day_key(&d) == day_key(&js_sys::Date::new_0()) {
        true => time,
        false => format!("{}, {time}", day_text(&d)),
    }
}

/// "Thu 4 Dec 2026, 14:31:20" in the device's time zone.
pub(super) fn full_time(iso: &str) -> Option<String> {
    let d = local_date(iso)?;
    let time = clock_text(
        d.get_hours(),
        d.get_minutes(),
        Some(d.get_seconds()),
        half_day(),
    );
    Some(format!("{} {}, {time}", day_text(&d), d.get_full_year()))
}

/// The time shown on a message: "14:31" today, "Thu 4 Dec, 14:31" on any other day; nothing
/// when chat times are off.
pub(super) fn time_label(iso: Signal<Option<String>>) -> Memo<Option<String>> {
    let today = use_context::<Today>();
    let prefs = crate::state::get().prefs;
    Memo::new(move |_| {
        if prefs.text("chatTimes") == "off" {
            return None;
        }
        let d = iso.with(|t| t.as_deref().and_then(local_date))?;
        let time = clock_text(d.get_hours(), d.get_minutes(), None, half_day());
        let today = match today {
            Some(Today(t)) => t.get(),
            None => day_key(&js_sys::Date::new_0()),
        };
        Some(if today == day_key(&d) {
            time
        } else {
            format!("{}, {time}", day_text(&d))
        })
    })
}

/// When a message was sent, with the full date on hover. Nothing without a usable timestamp.
#[component]
pub(super) fn MsgTime(#[prop(into)] iso: Signal<Option<String>>) -> impl IntoView {
    let label = time_label(iso);
    let title = move || iso.with(|t| t.as_deref().and_then(full_time));
    view! {
        <Show when=move || label.with(Option::is_some)>
            <span class="tl-msg-time" title=title>{move || label.get()}</span>
        </Show>
    }
}

/// When one step of a turn (a tool call, thinking, a reply on the way) last moved: on hover, or
/// always, as Settings → Chat → Times says.
#[component]
pub(super) fn StepTime(#[prop(into)] iso: Signal<Option<String>>) -> impl IntoView {
    let prefs = crate::state::get().prefs;
    let mode = Memo::new(move |_| prefs.text("chatTimes"));
    view! {
        <Show when=move || mode.with(|m| m == "hover" || m == "always")>
            <span class="step-time" class:always=move || mode.with(|m| m == "always")>
                <MsgTime iso=iso />
            </span>
        </Show>
    }
}

/// One of the theme's accent hues per person, stable across reloads.
pub(super) fn person_hue(principal_id: &str) -> &'static str {
    const HUES: [&str; 3] = ["var(--coral)", "var(--violet)", "var(--mint)"];
    let h = principal_id
        .bytes()
        .fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    HUES[h as usize % HUES.len()]
}

pub(super) fn initial(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".to_owned())
}

/// A user message with its sender: side, avatar and name, device chip, time. `bubble` is the
/// plain bubble it wraps.
#[component]
pub fn SenderMessage(
    sender: Sender,
    side: Side,
    #[prop(into)] pos: Signal<RunPos>,
    timestamp: Option<String>,
    children: Children,
) -> impl IntoView {
    let vp = crate::state::get().viewport;
    let phone = move || vp.phone();
    let full_time = timestamp.as_deref().and_then(full_time);
    let device = sender.device_text();
    let ico = sender.kind().ico();
    let person = sender.person();
    let from_text = sender.from_text();
    let relayed = sender.source.is_some();
    let hue = person_hue(&sender.principal_id);
    let chip_text = match side {
        Side::MineHere => "This device".to_owned(),
        _ => device.clone(),
    };
    let details = RwSignal::new(false);
    let opened = RwSignal::new(false);

    // Long press (phone) opens the details; a move or an early release is a scroll or a tap.
    let timer = StoredValue::new(None::<i32>);
    let cancel = move || {
        if let Some(id) = timer.try_update_value(Option::take).flatten() {
            if let Some(w) = web_sys::window() {
                w.clear_timeout_with_handle(id);
            }
        }
    };
    let on_down = move |_: web_sys::PointerEvent| {
        if !vp.phone() {
            return;
        }
        cancel();
        let cb = wasm_bindgen::closure::Closure::once_into_js(move || {
            let _ = timer.try_set_value(None);
            let _ = opened.try_set(true);
            let _ = details.try_set(true);
        });
        let id = web_sys::window().and_then(|w| {
            w.set_timeout_with_callback_and_timeout_and_arguments_0(
                wasm_bindgen::JsCast::unchecked_ref(&cb),
                LONG_PRESS_MS,
            )
            .ok()
        });
        timer.set_value(id);
    };
    on_cleanup(cancel);

    let title = {
        let mut parts = vec![if side.mine() {
            "You".to_owned()
        } else {
            from_text.clone()
        }];
        // "Alice via Discord" already names where it came from.
        if !relayed {
            parts.push(device.clone());
        }
        if let Some(t) = &full_time {
            parts.push(t.clone());
        }
        parts.join(" · ")
    };
    let other_device = side == Side::MineElsewhere;
    // Right for this device and for my verified user elsewhere (amber chip); other devices
    // matched only by principal sit left with everyone else.
    let right = side.right(&sender);
    let name_for_head = StoredValue::new(from_text.clone());
    let device_for_sheet = device.clone();
    let from = if side.mine() {
        "You".to_owned()
    } else {
        from_text.clone()
    };
    let chip_text = StoredValue::new(chip_text);
    let from = StoredValue::new(from);
    let device_for_sheet = StoredValue::new(device_for_sheet);
    let full_time = StoredValue::new(full_time);
    let title = StoredValue::new(title);
    let timestamp = StoredValue::new(timestamp);
    view! {
        <div
            class="tl-msg m-enter"
            class:mine=right
            class:theirs=!right
            class:first=move || pos.get().first
            class:last=move || pos.get().last
            style=format!("--who:{hue}")
            on:pointerdown=on_down
            on:pointerup=move |_| cancel()
            on:pointercancel=move |_| cancel()
            on:pointermove=move |_| cancel()
            on:contextmenu=move |ev: web_sys::MouseEvent| {
                if vp.phone() {
                    ev.prevent_default();
                }
            }
        >
            <Show when=move || !right && pos.get().first>
                <div class="tl-msg-name">{name_for_head.get_value()}</div>
            </Show>
            <div class="tl-msg-row">
                {(!right).then(|| view! {
                    <span class="tl-avatar" aria-hidden="true" class:hidden=move || !pos.get().last>
                        {initial(&person)}
                    </span>
                })}
                {children()}
            </div>
            <Show when=move || pos.get().last>
                <div class="tl-msg-meta" title=title.get_value()>
                    <span class="tl-device" class:other=other_device class:glyph=phone>
                        <Icon ico=ico size=12.0 />
                        <Show when=move || !phone()>
                            <span>{chip_text.get_value()}</span>
                        </Show>
                    </span>
                    <MsgTime iso=Signal::stored(timestamp.get_value()) />
                </div>
            </Show>
        </div>
        // Mounted on first long press only: the Sheet portals to <body> through a deferred
        // effect, which read this row's disposed signals when the row was rebuilt before it ran.
        <Show when=move || opened.get()>
        <Sheet open=details on_close=Callback::new(move |_| details.set(false)) title="Message".to_owned() width=360.0>
            <dl class="tl-msg-details">
                <dt>"From"</dt>
                <dd>{from.get_value()}</dd>
                <dt>{if relayed { "Via" } else { "Device" }}</dt>
                <dd class:other=other_device>
                    <Icon ico=ico size=13.0 />
                    <span>{device_for_sheet.get_value()}</span>
                    {(side == Side::MineHere).then(|| view! { <span class="tl-msg-faint">" · this device"</span> })}
                </dd>
                <dt>"Sent"</dt>
                <dd>{full_time.get_value().unwrap_or_else(|| "Unknown".to_owned())}</dd>
            </dl>
        </Sheet>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sender(principal: &str, key: &str) -> Value {
        json!({"type": "user_message", "text": "hi",
               "sender": {"principalId": principal, "clientKey": key}})
    }

    #[test]
    fn clock_in_both_formats() {
        assert_eq!(clock_text(14, 5, None, false), "14:05");
        assert_eq!(clock_text(14, 5, Some(9), true), "2:05:09 PM");
        assert_eq!(clock_text(0, 0, None, true), "12:00 AM");
        assert_eq!(clock_text(12, 30, None, true), "12:30 PM");
    }

    #[test]
    fn parses_sender_and_skips_rows_without_one() {
        let s = Sender::of(&json!({"sender": {
            "principalId": "prn_p", "displayName": "Priya", "clientKey": "k1",
            "clientType": "browser", "deviceName": "Chrome on Windows", "platform": "web"
        }}))
        .unwrap();
        assert_eq!(s.person(), "Priya");
        assert_eq!(s.device_text(), "Chrome on Windows");
        assert_eq!(s.kind(), DeviceKind::Web);
        assert!(Sender::of(&json!({"type": "user_message", "text": "hi"})).is_none());
        assert!(Sender::of(&json!({"sender": {"principalId": "x"}})).is_none());
    }

    #[test]
    fn device_falls_back_to_platform_then_client_type() {
        let s = Sender::of(&json!({"sender": {"principalId": "owner", "clientKey": "k",
                                               "platform": "android"}}))
        .unwrap();
        assert_eq!(s.device_text(), "Phone");
        assert_eq!(s.kind().ico(), Ico::Smartphone);
        assert_eq!(s.person(), "Owner");
        let s = Sender::of(&json!({"sender": {"principalId": "p", "clientKey": "k",
                                               "clientType": "cli"}}))
        .unwrap();
        assert_eq!(s.kind(), DeviceKind::Terminal);
        assert_eq!(s.person(), "Someone");
    }

    #[test]
    fn an_owner_goes_by_their_name_then_their_device() {
        let person = |more: Value| {
            let mut s = json!({"principalId": "owner", "clientKey": "k"});
            s.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            Sender::of(&json!({ "sender": s })).unwrap().person()
        };
        assert_eq!(person(json!({"deviceName": "Pixel 8 Pro"})), "Pixel 8 Pro");
        assert_eq!(
            person(json!({"deviceName": "Pixel 8 Pro", "userName": "Ada"})),
            "Ada"
        );
        assert_eq!(person(json!({})), "Owner");
        // A relayed author reads as they do at the source.
        assert_eq!(
            person(json!({"displayName": "ada7", "userName": "Ada", "source": "discord"})),
            "ada7"
        );
    }

    #[test]
    fn relayed_message_reads_author_via_discord() {
        let s = Sender::of(&json!({"sender": {
            "principalId": "discord:123", "displayName": "alice", "clientKey": "bridge",
            "clientType": "cli", "source": "discord"
        }}))
        .unwrap();
        assert_eq!(s.from_text(), "alice via Discord");
        assert_eq!(s.device_text(), "Discord");
        assert_eq!(s.kind(), DeviceKind::Relayed);
        // The bridge runs as the owner, but a relayed author is never "me".
        let me = Viewer {
            principal_id: Some("owner".into()),
            client_key: Some("bridge".into()),
            user_id: None,
        };
        assert_eq!(me.side(&s), Side::Theirs);
        // Two Discord authors through the one bridge are separate runs.
        let bob = Sender::of(&json!({"sender": {
            "principalId": "discord:456", "displayName": "bob", "clientKey": "bridge",
            "source": "discord"
        }}))
        .unwrap();
        assert_ne!(s.run_key(), bob.run_key());
        // A Frogg client's message is unchanged.
        let own = Sender::of(&sender("owner", "desk")).unwrap();
        assert_eq!(own.source_text(), None);
        assert_eq!(own.from_text(), "Owner");
    }

    #[test]
    fn side_tells_mine_here_from_my_other_device_and_theirs() {
        let me = Viewer {
            principal_id: Some("owner".into()),
            client_key: Some("desk".into()),
            user_id: None,
        };
        let of = |p, k| Sender::of(&sender(p, k)).unwrap();
        assert_eq!(me.side(&of("owner", "desk")), Side::MineHere);
        assert_eq!(me.side(&of("owner", "phone")), Side::MineElsewhere);
        assert_eq!(me.side(&of("prn_priya", "web")), Side::Theirs);
        assert_eq!(Viewer::default().side(&of("owner", "desk")), Side::Theirs);
    }

    #[test]
    fn verified_same_user_from_elsewhere_is_mine() {
        let me = Viewer {
            principal_id: Some("prn_ada".into()),
            client_key: Some("desk".into()),
            user_id: Some("u_ada".into()),
        };
        let with = |v: Value| Sender::of(&json!({ "sender": v })).unwrap();
        // Discord, verified as me: my side, amber chip.
        let discord = with(json!({"principalId": "discord:1", "clientKey": "bridge",
            "source": "discord", "userId": "u_ada", "verified": true}));
        assert_eq!(me.side(&discord), Side::MineElsewhere);
        assert!(Side::MineElsewhere.right(&discord));
        // Same claim, unverified: stays theirs.
        let unverified = with(json!({"principalId": "discord:1", "clientKey": "bridge",
            "source": "discord", "userId": "u_ada", "verified": false}));
        assert_eq!(me.side(&unverified), Side::Theirs);
        assert!(!Side::Theirs.right(&unverified));
        // Same principal on another device, no verified user: mine but left, as before.
        let legacy = with(json!({"principalId": "prn_ada", "clientKey": "phone"}));
        assert_eq!(me.side(&legacy), Side::MineElsewhere);
        assert!(!Side::MineElsewhere.right(&legacy));
        // Verified, but another user: theirs.
        let bob = with(json!({"principalId": "prn_bob", "clientKey": "k",
            "userId": "u_bob", "verified": true}));
        assert_eq!(me.side(&bob), Side::Theirs);
        // My phone, another principal but my verified user.
        let phone = with(json!({"principalId": "prn_phone", "clientKey": "p",
            "userId": "u_ada", "verified": true}));
        assert_eq!(me.side(&phone), Side::MineElsewhere);
        // This device stays MineHere whatever the user stamp says.
        let here = with(json!({"principalId": "prn_ada", "clientKey": "desk",
            "userId": "u_ada", "verified": true}));
        assert_eq!(me.side(&here), Side::MineHere);
        // Without my user id (unassigned), a verified stamp does not make it mine.
        let anon = Viewer {
            user_id: None,
            ..me.clone()
        };
        assert_eq!(anon.side(&discord), Side::Theirs);
        assert!(discord.verified && discord.user_id.as_deref() == Some("u_ada"));
    }

    #[test]
    fn viewer_reads_server_info() {
        let v = Viewer::from_server_info(&json!({
            "status": "server_info", "callerPrincipalId": "owner", "callerClientKey": "abc"
        }));
        assert_eq!(v.principal_id.as_deref(), Some("owner"));
        assert_eq!(v.client_key.as_deref(), Some("abc"));
    }

    #[test]
    fn consecutive_same_sender_rows_share_a_run() {
        let k = |s: &str| Some(s.to_owned());
        let pos = run_positions(&[
            (1, k("a")),
            (2, k("a")),
            (3, k("b")),
            (4, None),
            (5, k("b")),
            (6, k("b")),
            (7, k("b")),
        ]);
        let p = |uid| pos[&uid];
        assert_eq!(
            p(1),
            RunPos {
                first: true,
                last: false
            }
        );
        assert_eq!(
            p(2),
            RunPos {
                first: false,
                last: true
            }
        );
        assert_eq!(
            p(3),
            RunPos {
                first: true,
                last: true
            }
        );
        assert!(!pos.contains_key(&4));
        assert_eq!(
            p(5),
            RunPos {
                first: true,
                last: false
            }
        );
        assert_eq!(
            p(6),
            RunPos {
                first: false,
                last: false
            }
        );
        assert_eq!(
            p(7),
            RunPos {
                first: false,
                last: true
            }
        );
    }

    #[test]
    fn initials_and_hues_are_stable() {
        assert_eq!(initial("priya"), "P");
        assert_eq!(initial("  "), "?");
        assert_eq!(person_hue("prn_x"), person_hue("prn_x"));
    }
}
