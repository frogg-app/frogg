//! Device-local preferences (ui-next `prefs.ts`): settings the daemon does not hold, persisted as
//! one JSON object under the same key. Values are JSON so every ui-next pref round-trips; typed
//! reads go through [`Prefs::get`] or the named helpers.

use leptos::prelude::*;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Map, Value};

use super::storage;

const KEY: &str = "frogg.next.prefs";
const METER_DEFAULTS_V: u64 = 2;
/// Bumped when reasoning started open by default (#145): drops the old saved `false`.
const REASONING_DEFAULTS_V: u64 = 1;
/// Bumped when worktree-only Unattended went off by default: drops the old saved `true`.
const UNATTENDED_DEFAULTS_V: u64 = 1;
/// Bumped when new sessions started in Auto by default: drops the old saved `edits`.
const MODE_DEFAULTS_V: u64 = 1;
/// Bumped when chat times went to the 12-hour clock by default: drops the old saved `24`.
const TIME_DEFAULTS_V: u64 = 1;
/// Providers with a per-provider reasoning override in Settings.
pub const REASONING_PROVIDERS: &[&str] = &[
    "claude",
    "codex",
    "antigravity",
    "opencode",
    "copilot",
    "cursor",
    "amp",
];

fn ch(inbox: bool, desktop: bool, sound: bool) -> Value {
    json!({ "inbox": inbox, "desktop": desktop, "sound": sound })
}

/// How the rail shows its names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailMode {
    /// It widens while pointed at.
    Hover,
    /// Always wide.
    Open,
    /// Never wide; each icon has its name as a tooltip.
    Icons,
}

impl RailMode {
    pub fn id(self) -> &'static str {
        match self {
            Self::Hover => "hover",
            Self::Open => "open",
            Self::Icons => "icons",
        }
    }

    pub fn from_id(id: &str) -> Self {
        match id {
            "open" => Self::Open,
            "icons" => Self::Icons,
            _ => Self::Hover,
        }
    }

    /// The one the rail's own button goes to.
    pub fn next(self) -> Self {
        match self {
            Self::Hover => Self::Open,
            Self::Open => Self::Icons,
            Self::Icons => Self::Hover,
        }
    }
}

/// `PREF_DEFAULTS` from prefs.ts.
pub fn defaults() -> Map<String, Value> {
    let v = json!({
        "buttonStyle": "gradient",
        "logoMotion": "ripple",
        "shapeLang": "chamfer",
        "toastStyle": "bracket",
        "stateStyle": "edge",
        "subworkStyle": "chip",
        "textReveal": "fade",
        "headingReveal": "stagger",
        "busyEnter": "steer",
        "attachmentLimitMb": "0",
        "toolCalls": "full",
        "expandReasoning": true,
        "reasoningByProvider": {},
        "senderInSolo": true,
        "chatTimes": "hover",
        "timeFormat": "12",
        "serviceUrls": "ask",
        "prLinks": "tool",
        "hiddenFolders": false,
        "folderFavourites": null,
        "scrollback": 10000,
        "copyOnSelect": false,
        "keepDays": "30",
        "railBadge": "attention",
        "offerRemoveAfterMerge": true,
        "serviceHintDismissed": {},
        "deliver": {
            "needsYou": ch(true, true, true),
            "failed": ch(true, true, false),
            "finished": ch(true, true, false),
            "host": ch(true, true, false),
            "updates": ch(true, false, false),
            "pairing": ch(true, true, true),
        },
        "playSound": true,
        "notifyEnabled": true,
        "notifyFinished": true,
        "notifyPermission": true,
        "notifyError": true,
        "notifyMuted": [],
        "notifyPluginSessions": true,
        "quietFrom": "22:00",
        "quietTo": "07:30",
        "companion": true,
        "dictation": true,
        "dictationAutoSend": false,
        "defaultMode": "auto",
        "allowUnattended": true,
        "unattendedWorktreesOnly": false,
        "shiftTab": "safe",
        "meterTimer": true,
        "meterSeconds": 120,
        "meterHover": false,
        "meterAfterReply": false,
        "warnPct": 65,
        "criticalPct": 90,
        "meterAnimate": true,
        "meterCost": false,
        "resumeCountdown": "reset",
        "staleCacheWarning": true,
        "railPinned": false,
        "railIcons": false,
        "terminalListHidden": false,
        "terminalsAllHosts": true,
        "allHosts": false,
        "archiveSort": "recent",
        "historySort": "recent",
        "sessionsWithTerminals": false,
        "autoPinTabs": false,
        "scmGraph": true,
        "scmSha": true,
        "scmAuthor": false,
        "scmDate": true,
        "scmCompact": false,
        "scmBaseCommits": true,
        "scmStashes": true,
        "toastSeconds": 5,
        "railOrder": [],
        "railHidden": [],
        "textSize": "100",
        "codeSize": "100",
        "syntaxTheme": "",
        "language": "en",
        "keybindings": {},
    });
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

/// Saved prefs over the defaults; `deliver` merges per kind like prefs.ts.
fn load() -> Map<String, Value> {
    let mut prefs = defaults();
    let Some(Value::Object(mut saved)) = storage::get_json::<Value>(KEY) else {
        return prefs;
    };
    if saved
        .get("meterDefaultsV")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        < METER_DEFAULTS_V
    {
        for k in ["meterSeconds", "meterHover", "meterAfterReply"] {
            saved.remove(k);
        }
    }
    if saved
        .get("reasoningDefaultsV")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        < REASONING_DEFAULTS_V
    {
        saved.remove("expandReasoning");
    }
    if saved
        .get("unattendedDefaultsV")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        < UNATTENDED_DEFAULTS_V
    {
        saved.remove("unattendedWorktreesOnly");
    }
    if saved
        .get("modeDefaultsV")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        < MODE_DEFAULTS_V
        && saved.get("defaultMode").and_then(Value::as_str) == Some("edits")
    {
        saved.remove("defaultMode");
    }
    if saved
        .get("timeDefaultsV")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        < TIME_DEFAULTS_V
    {
        saved.remove("timeFormat");
    }
    if let (Some(Value::Object(d)), Some(Value::Object(s))) =
        (prefs.get("deliver").cloned(), saved.remove("deliver"))
    {
        let mut merged = d;
        merged.extend(s);
        prefs.insert("deliver".into(), Value::Object(merged));
    }
    prefs.extend(saved);
    prefs
}

#[derive(Clone, Copy)]
pub struct Prefs {
    pub all: RwSignal<Map<String, Value>>,
}

impl Prefs {
    pub fn init() -> Self {
        let all = RwSignal::new(load());
        Effect::new(move |_| {
            let mut out = all.get();
            out.insert("meterDefaultsV".into(), json!(METER_DEFAULTS_V));
            out.insert("reasoningDefaultsV".into(), json!(REASONING_DEFAULTS_V));
            out.insert("unattendedDefaultsV".into(), json!(UNATTENDED_DEFAULTS_V));
            out.insert("modeDefaultsV".into(), json!(MODE_DEFAULTS_V));
            out.insert("timeDefaultsV".into(), json!(TIME_DEFAULTS_V));
            storage::set_json(KEY, &out);
        });
        Self { all }
    }

    /// A pref, typed; the default when unset or the wrong shape. Reactive.
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> T {
        let v = self.all.with(|m| m.get(key).cloned());
        v.and_then(|v| serde_json::from_value(v).ok())
            .or_else(|| {
                defaults()
                    .remove(key)
                    .and_then(|v| serde_json::from_value(v).ok())
            })
            .expect("pref has a default of this type")
    }

    /// [`Prefs::get`] without subscribing: for values read once at setup.
    pub fn get_untracked<T: DeserializeOwned>(&self, key: &str) -> T {
        untrack(|| self.get(key))
    }

    pub fn set<T: Serialize>(&self, key: &str, value: T) {
        if let Ok(v) = serde_json::to_value(value) {
            self.all.update(|m| {
                m.insert(key.to_owned(), v);
            });
        }
    }

    pub fn flag(&self, key: &str) -> bool {
        self.all
            .with(|m| m.get(key).and_then(Value::as_bool))
            .unwrap_or(false)
    }

    pub fn text(&self, key: &str) -> String {
        self.all
            .with(|m| m.get(key).and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default()
    }

    /// A provider's reasoning override: "open", "closed", or "" to follow the global toggle.
    pub fn reasoning_override(&self, provider: &str) -> String {
        self.all.with(|m| {
            m.get("reasoningByProvider")
                .and_then(|o| o.get(provider))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        })
    }

    pub fn set_reasoning_override(&self, provider: &str, v: &str) {
        self.all.update(|m| {
            let mut o = m
                .get("reasoningByProvider")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if v.is_empty() {
                o.remove(provider);
            } else {
                o.insert(provider.to_owned(), json!(v));
            }
            m.insert("reasoningByProvider".into(), Value::Object(o));
        });
    }

    /// Whether reasoning starts expanded for this provider id.
    pub fn reasoning_open(&self, provider: &str) -> bool {
        match self.reasoning_override(provider).as_str() {
            "open" => true,
            "closed" => false,
            _ => self.get::<bool>("expandReasoning"),
        }
    }

    pub fn rail_mode(&self) -> RailMode {
        if self.flag("railIcons") {
            RailMode::Icons
        } else if self.flag("railPinned") {
            RailMode::Open
        } else {
            RailMode::Hover
        }
    }

    pub fn set_rail_mode(&self, mode: RailMode) {
        self.set("railIcons", mode == RailMode::Icons);
        self.set("railPinned", mode == RailMode::Open);
    }

    /// Toast time on screen in ms; 0 keeps toasts until dismissed.
    pub fn toast_ms(&self) -> u32 {
        let sec = self
            .all
            .with_untracked(|m| m.get("toastSeconds").and_then(Value::as_f64))
            .unwrap_or(5.0);
        if sec.is_finite() && sec >= 0.0 {
            (sec * 1000.0) as u32
        } else {
            crate::theme::TOAST_LIFE_MS
        }
    }
}
