//! User-rebindable keyboard shortcuts (classic `keyboard-shortcuts-dialog.tsx`). Every global
//! shortcut is an [`Action`] with a default [`Combo`]; the user's overrides live in the
//! `keybindings` device pref as `{ actionId: "Mod+K" | null }` (null = cleared, missing =
//! default). `shell::keys` and the sessions filter dispatch through [`action_for_event`] /
//! [`matches_event`], so a rebind changes what the keys do.
//!
//! Combos are written as `+`-joined parts: `Mod` (⌘ on Apple, Ctrl elsewhere), `Ctrl` (the
//! Control key itself, distinct from ⌘ only on Apple), `Alt`, `Shift`, then one key named like
//! `KeyboardEvent.key` lowercased (`k`, `escape`, `/`, `` ` ``, `space`, `arrowup`).

use serde_json::{Map, Value};

pub const PREF_KEY: &str = "keybindings";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Palette,
    NewSession,
    NextSession,
    PrevSession,
    Approve,
    Deny,
    FilterSessions,
    NewTerminal,
}

pub const ACTIONS: [Action; 8] = [
    Action::Palette,
    Action::NewSession,
    Action::NextSession,
    Action::PrevSession,
    Action::Approve,
    Action::Deny,
    Action::FilterSessions,
    Action::NewTerminal,
];

impl Action {
    pub fn id(self) -> &'static str {
        match self {
            Action::Palette => "palette",
            Action::NewSession => "newSession",
            Action::NextSession => "nextSession",
            Action::PrevSession => "prevSession",
            Action::Approve => "approve",
            Action::Deny => "deny",
            Action::FilterSessions => "filterSessions",
            Action::NewTerminal => "newTerminal",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Action::Palette => "Command palette",
            Action::NewSession => "New session",
            Action::NextSession => "Next session",
            Action::PrevSession => "Previous session",
            Action::Approve => "Approve permission",
            Action::Deny => "Deny permission",
            Action::FilterSessions => "Filter sessions",
            Action::NewTerminal => "New terminal",
        }
    }

    pub fn default_combo(self) -> Combo {
        let s = match self {
            Action::Palette => "Mod+K",
            Action::NewSession => "Mod+N",
            Action::NextSession => "J",
            Action::PrevSession => "K",
            Action::Approve => "A",
            Action::Deny => "Escape",
            Action::FilterSessions => "/",
            Action::NewTerminal => "Ctrl+`",
        };
        Combo::parse(s).expect("default combo parses")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Combo {
    pub mod_: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: String,
}

/// `KeyboardEvent.key` (lowercased) for keys that are only modifiers; never a combo's key.
const MODIFIER_KEYS: &[&str] = &[
    "meta", "control", "alt", "shift", "os", "altgraph", "capslock", "fn", "super", "hyper",
];

fn norm_key(k: &str) -> Option<String> {
    let k = match k.to_lowercase().as_str() {
        " " => "space".to_owned(),
        "esc" => "escape".to_owned(),
        other => other.to_owned(),
    };
    (!k.is_empty() && !MODIFIER_KEYS.contains(&k.as_str())).then_some(k)
}

impl Combo {
    /// Parses `Mod+Shift+K`-style text; case-insensitive, `Cmd`/`Meta`/`⌘` alias `Mod`,
    /// `Control` aliases `Ctrl`, `Option` aliases `Alt`. A trailing `+` key is allowed (`Mod++`).
    pub fn parse(s: &str) -> Option<Combo> {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        let (mods, key) = if s == "+" {
            ("", "+")
        } else if let Some(m) = s.strip_suffix("++") {
            (m, "+")
        } else {
            match s.rsplit_once('+') {
                Some((m, k)) => (m, k),
                None => ("", s),
            }
        };
        let mut c = Combo {
            key: norm_key(key)?,
            ..Combo::default()
        };
        for part in mods.split('+').filter(|p| !p.is_empty()) {
            match part.trim().to_lowercase().as_str() {
                "mod" | "cmd" | "command" | "meta" | "⌘" => c.mod_ = true,
                "ctrl" | "control" | "⌃" => c.ctrl = true,
                "alt" | "option" | "opt" | "⌥" => c.alt = true,
                "shift" | "⇧" => c.shift = true,
                _ => return None,
            }
        }
        Some(c)
    }

    /// Canonical text form, the one stored in prefs.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for (on, name) in [
            (self.mod_, "Mod+"),
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
        ] {
            if on {
                out.push_str(name);
            }
        }
        out.push_str(&if self.key.chars().count() == 1 {
            self.key.to_uppercase()
        } else {
            self.key.clone()
        });
        out
    }

    /// Whether the combo has no modifier besides Shift: it fires only outside text fields.
    pub fn bare(&self) -> bool {
        !self.mod_ && !self.ctrl && !self.alt
    }

    /// The combo as this platform's keyboard sees it: off Apple, Ctrl and Mod are one key.
    pub fn normalised(&self, apple: bool) -> Combo {
        let mut c = self.clone();
        if !apple && c.ctrl {
            c.ctrl = false;
            c.mod_ = true;
        }
        c
    }

    /// A combo from raw key-event fields: `meta` and `ctrl` are the physical keys.
    pub fn from_event_parts(
        key: &str,
        code: &str,
        meta: bool,
        ctrl: bool,
        alt: bool,
        shift: bool,
        apple: bool,
    ) -> Option<Combo> {
        // Ctrl+` reports odd keys on some layouts; the physical key settles it.
        let key = if code == "Backquote" && (ctrl || meta) {
            "`"
        } else {
            key
        };
        let key = norm_key(key)?;
        // A shifted printable key already spells the shift ("?", "K"); keep Shift only for
        // letters and named keys so "/" vs "?" stay distinct without a spurious Shift.
        let printable_symbol =
            key.chars().count() == 1 && !key.chars().next().is_some_and(char::is_alphabetic);
        Some(Combo {
            mod_: if apple { meta } else { meta || ctrl },
            ctrl: apple && ctrl,
            alt,
            shift: shift && !printable_symbol,
            key,
        })
    }

    /// Display form: Apple symbols on Apple, `Ctrl+Shift+K` elsewhere.
    pub fn display(&self, apple: bool) -> String {
        let key = match self.key.as_str() {
            "escape" => "Esc".to_owned(),
            "space" => "Space".to_owned(),
            "enter" => if apple { "↵" } else { "Enter" }.to_owned(),
            "arrowup" => "↑".to_owned(),
            "arrowdown" => "↓".to_owned(),
            "arrowleft" => "←".to_owned(),
            "arrowright" => "→".to_owned(),
            "backspace" => if apple { "⌫" } else { "Backspace" }.to_owned(),
            "tab" => "Tab".to_owned(),
            k if k.chars().count() == 1 => k.to_uppercase(),
            k => {
                let mut c = k.chars();
                c.next()
                    .map(|f| f.to_uppercase().chain(c).collect())
                    .unwrap_or_default()
            }
        };
        if apple {
            let mut out = String::new();
            for (on, sym) in [
                (self.ctrl, "⌃"),
                (self.alt, "⌥"),
                (self.shift, "⇧"),
                (self.mod_, "⌘"),
            ] {
                if on {
                    out.push_str(sym);
                }
            }
            out + &key
        } else {
            let n = self.normalised(false);
            let mut out = String::new();
            for (on, name) in [(n.mod_, "Ctrl+"), (n.alt, "Alt+"), (n.shift, "Shift+")] {
                if on {
                    out.push_str(name);
                }
            }
            out + &key
        }
    }
}

/// The user's overrides: `Some(None)` is cleared, `None` is the default.
fn override_of(overrides: &Map<String, Value>, a: Action) -> Option<Option<Combo>> {
    match overrides.get(a.id())? {
        Value::Null => Some(None),
        Value::String(s) => Combo::parse(s).map(Some),
        _ => None,
    }
}

/// The effective binding of `a` given the stored overrides.
pub fn binding(overrides: &Map<String, Value>, a: Action) -> Option<Combo> {
    override_of(overrides, a).unwrap_or_else(|| Some(a.default_combo()))
}

pub fn is_default(overrides: &Map<String, Value>, a: Action) -> bool {
    binding(overrides, a) == Some(a.default_combo())
}

/// Other actions already bound to `combo` on this platform.
pub fn conflicts(
    overrides: &Map<String, Value>,
    action: Action,
    combo: &Combo,
    apple: bool,
) -> Vec<Action> {
    let want = combo.normalised(apple);
    ACTIONS
        .into_iter()
        .filter(|a| *a != action)
        .filter(|a| binding(overrides, *a).is_some_and(|c| c.normalised(apple) == want))
        .collect()
}

/// Binds `action` to `combo` (None clears it); a binding equal to the default drops the override.
pub fn set(overrides: &mut Map<String, Value>, action: Action, combo: Option<&Combo>) {
    match combo {
        Some(c) if *c == action.default_combo() => {
            overrides.remove(action.id());
        }
        Some(c) => {
            overrides.insert(action.id().into(), Value::String(c.to_text()));
        }
        None => {
            overrides.insert(action.id().into(), Value::Null);
        }
    }
}

pub fn reset(overrides: &mut Map<String, Value>, action: Action) {
    overrides.remove(action.id());
}

pub fn reset_all(overrides: &mut Map<String, Value>) {
    overrides.clear();
}

/// Which action, if any, `combo` triggers.
pub fn resolve(overrides: &Map<String, Value>, combo: &Combo, apple: bool) -> Option<Action> {
    let want = combo.normalised(apple);
    ACTIONS
        .into_iter()
        .find(|a| binding(overrides, *a).is_some_and(|c| c.normalised(apple) == want))
}

// ---- Browser glue -------------------------------------------------------------------------

/// The stored overrides (reactive).
pub fn overrides() -> Map<String, Value> {
    let prefs = super::get().prefs;
    match prefs.get::<Value>(PREF_KEY) {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

pub fn update(f: impl FnOnce(&mut Map<String, Value>)) {
    let prefs = super::get().prefs;
    let mut m = leptos::prelude::untrack(overrides);
    f(&mut m);
    prefs.set(PREF_KEY, Value::Object(m));
}

pub fn event_combo(ev: &web_sys::KeyboardEvent) -> Option<Combo> {
    Combo::from_event_parts(
        &ev.key(),
        &ev.code(),
        ev.meta_key(),
        ev.ctrl_key(),
        ev.alt_key(),
        ev.shift_key(),
        super::kbd::is_apple(),
    )
}

/// The action a key event triggers under the user's bindings.
pub fn action_for_event(ev: &web_sys::KeyboardEvent) -> Option<Action> {
    let combo = event_combo(ev)?;
    resolve(
        &leptos::prelude::untrack(overrides),
        &combo,
        super::kbd::is_apple(),
    )
}

pub fn matches_event(action: Action, ev: &web_sys::KeyboardEvent) -> bool {
    action_for_event(ev) == Some(action)
}

/// The current binding of `action` as this keyboard spells it, or None when cleared (reactive).
pub fn hint(action: Action) -> Option<String> {
    binding(&overrides(), action).map(|c| c.display(super::kbd::is_apple()))
}

/// Touch-only devices (no hover, coarse pointer) have no keyboard shortcuts to configure.
pub fn touch_only() -> bool {
    web_sys::window()
        .and_then(|w| {
            w.match_media("(hover: none) and (pointer: coarse)")
                .ok()
                .flatten()
        })
        .is_some_and(|m| m.matches())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(s: &str) -> Combo {
        Combo::parse(s).unwrap()
    }

    #[test]
    fn parses_and_round_trips() {
        assert_eq!(c("mod+shift+k").to_text(), "Mod+Shift+K");
        assert_eq!(c("Cmd+K"), c("Mod+K"));
        assert_eq!(c("⌘K".replace('⌘', "⌘+").as_str()), c("Mod+K"));
        assert_eq!(c("Control+`").to_text(), "Ctrl+`");
        assert_eq!(c("Mod++").key, "+");
        assert_eq!(c("Esc").key, "escape");
        assert_eq!(c("escape").to_text(), "escape");
        assert!(Combo::parse("").is_none());
        assert!(Combo::parse("Mod+").is_none());
        assert!(Combo::parse("Hyper+K").is_none());
        assert!(Combo::parse("Shift").is_none());
        for a in ACTIONS {
            let d = a.default_combo();
            assert_eq!(Combo::parse(&d.to_text()), Some(d));
        }
    }

    #[test]
    fn event_parts_map_per_platform() {
        let pc = Combo::from_event_parts("k", "KeyK", false, true, false, false, false).unwrap();
        assert_eq!(pc, c("Mod+K"));
        let mac = Combo::from_event_parts("k", "KeyK", false, true, false, false, true).unwrap();
        assert_eq!(mac, c("Ctrl+K"));
        let q = Combo::from_event_parts("?", "Slash", false, false, false, true, false).unwrap();
        assert_eq!(q, c("?"));
        let bt = Combo::from_event_parts("Dead", "Backquote", false, true, false, false, false);
        assert_eq!(bt.unwrap().normalised(false), c("Ctrl+`").normalised(false));
        assert!(
            Combo::from_event_parts("Shift", "ShiftLeft", false, false, false, true, false)
                .is_none()
        );
    }

    #[test]
    fn displays() {
        assert_eq!(c("Mod+Shift+K").display(true), "⇧⌘K");
        assert_eq!(c("Mod+Shift+K").display(false), "Ctrl+Shift+K");
        assert_eq!(c("Ctrl+`").display(false), "Ctrl+`");
        assert_eq!(c("Escape").display(false), "Esc");
    }

    #[test]
    fn defaults_resolve() {
        let m = Map::new();
        assert_eq!(resolve(&m, &c("Mod+K"), false), Some(Action::Palette));
        assert_eq!(resolve(&m, &c("Ctrl+`"), true), Some(Action::NewTerminal));
        assert_eq!(resolve(&m, &c("Mod+`"), true), None);
        assert_eq!(resolve(&m, &c("Mod+`"), false), Some(Action::NewTerminal));
        assert_eq!(resolve(&m, &c("J"), false), Some(Action::NextSession));
    }

    #[test]
    fn rebind_clear_and_reset() {
        let mut m = Map::new();
        set(&mut m, Action::Palette, Some(&c("Mod+P")));
        assert_eq!(resolve(&m, &c("Mod+P"), false), Some(Action::Palette));
        assert_eq!(resolve(&m, &c("Mod+K"), false), None);
        assert!(!is_default(&m, Action::Palette));
        set(&mut m, Action::Approve, None);
        assert_eq!(binding(&m, Action::Approve), None);
        assert_eq!(resolve(&m, &c("A"), false), None);
        reset(&mut m, Action::Palette);
        assert!(is_default(&m, Action::Palette));
        // Binding back to the default drops the override.
        set(&mut m, Action::NewSession, Some(&c("Mod+N")));
        assert!(!m.contains_key("newSession"));
        reset_all(&mut m);
        assert!(m.is_empty());
        // Junk in storage falls back to the default.
        m.insert("palette".into(), Value::from(3));
        assert!(is_default(&m, Action::Palette));
    }

    #[test]
    fn detects_conflicts() {
        let m = Map::new();
        assert_eq!(
            conflicts(&m, Action::NewSession, &c("Mod+K"), false),
            vec![Action::Palette]
        );
        assert!(conflicts(&m, Action::Palette, &c("Mod+K"), false).is_empty());
        // Ctrl and Mod collide only off Apple.
        assert_eq!(
            conflicts(&m, Action::Palette, &c("Mod+`"), false),
            vec![Action::NewTerminal]
        );
        assert!(conflicts(&m, Action::Palette, &c("Mod+`"), true).is_empty());
        let mut m = Map::new();
        set(&mut m, Action::Palette, None);
        assert!(conflicts(&m, Action::NewSession, &c("Mod+K"), false).is_empty());
    }
}
