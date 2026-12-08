//! The composer's usage meters (issue #173): context window fill for the last turn, plus the
//! session's provider account limits (Claude's 5-hour "Session" and "Weekly" windows, Codex's
//! windows) from `provider.usage.list`. Three small rings, detail on hover.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Map, Value};

use super::composer::ktok;
use crate::state::config::{ns, s};
use crate::state::sessions::parse_ms;
use crate::state::Session;

const RING: f64 = 14.0;
const RING_STROKE: f64 = 2.0;
/// Cached figures are fine: a forced read trips the provider's rate limit.
const MAX_AGE_MS: u64 = 300_000;

/// One limit window as the footer shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub pct: f64,
    pub resets_at: Option<String>,
}

/// The session (short) and weekly windows from one provider's usage entry.
pub fn pick_windows(provider: &Value) -> (Option<Window>, Option<Window>) {
    let windows = provider
        .get("windows")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let win = |w: &Value| -> Option<Window> {
        let pct = w.get("usedPct").and_then(Value::as_f64).or_else(|| {
            w.get("remainingPct")
                .and_then(Value::as_f64)
                .map(|r| 100.0 - r)
        })?;
        Some(Window {
            pct: pct.clamp(0.0, 100.0),
            resets_at: w.get("resetsAt").and_then(Value::as_str).map(str::to_owned),
        })
    };
    let find = |pred: &dyn Fn(&str, &str) -> bool| {
        windows
            .iter()
            .find(|w| pred(&s(w, "id").to_lowercase(), &s(w, "label").to_lowercase()))
            .and_then(win)
    };
    let session = find(&|id, label| id == "five_hour" || id == "session" || label == "session");
    let weekly =
        find(&|id, label| id == "weekly" || id == "seven_day" || label.starts_with("weekly"));
    (session, weekly)
}

/// "2h 13m", "4d 3h", "12m" until a reset; None once it has passed.
pub fn until(ms: f64) -> Option<String> {
    if ms <= 0.0 {
        return None;
    }
    let min = (ms / 60_000.0).ceil() as u64;
    let (d, h, m) = (min / 1440, (min % 1440) / 60, min % 60);
    Some(if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    })
}

fn tone(p: f64) -> &'static str {
    if p >= 90.0 {
        "var(--coral)"
    } else if p >= 70.0 {
        "var(--amber)"
    } else {
        "var(--cyan)"
    }
}

/// A ring, a short label and the percentage; `title` carries the detail.
fn ring(p: f64, tag: &'static str, title: String) -> impl IntoView {
    let t = tone(p);
    let r = (RING - RING_STROKE) / 2.0;
    let circ = 2.0 * std::f64::consts::PI * r;
    let c = RING / 2.0;
    view! {
        <span class="ctx-meter" title=title.clone() aria-label=title>
            <svg width=RING height=RING viewBox=format!("0 0 {RING} {RING}")>
                <circle cx=c cy=c r=r fill="none" stroke="var(--line2)" stroke-width=RING_STROKE />
                <circle
                    class="ctx-arc"
                    cx=c
                    cy=c
                    r=r
                    fill="none"
                    stroke=t
                    stroke-width=RING_STROKE
                    stroke-linecap="round"
                    stroke-dasharray=circ
                    stroke-dashoffset=circ * (1.0 - p / 100.0)
                    transform=format!("rotate(-90 {c} {c})")
                />
            </svg>
            <span class="t-mono ctx-tag">{tag}</span>
            <span class="t-mono ctx-pct" style=(p >= 70.0).then(|| format!("color:{t}"))>
                {format!("{p:.0}%")}
            </span>
        </span>
    }
}

fn window_title(name: &str, w: &Window, now: f64) -> String {
    let reset = w
        .resets_at
        .as_deref()
        .map(parse_ms)
        .filter(|ms| *ms > 0.0)
        .and_then(|ms| until(ms - now));
    match reset {
        Some(r) => format!("{name} limit {:.0}% used · resets in {r}", w.pct),
        None => format!("{name} limit {:.0}% used", w.pct),
    }
}

/// Context, session and weekly meters for the composer footer.
#[component]
pub fn UsageMeters(session: Memo<Option<Session>>) -> impl IntoView {
    let context = Memo::new(move |_| {
        let s = session.get()?;
        let u = s.agent.raw.get("lastUsage")?;
        let used = u.get("contextWindowUsedTokens")?.as_f64()?;
        let max = u.get("contextWindowMaxTokens")?.as_f64()?;
        (max > 0.0).then_some((used, max))
    });
    // (provider, pinned account, running): refetch on a switch and when a turn ends.
    let key = Memo::new(move |_| {
        session
            .try_with(|s| {
                s.as_ref().map(|s| {
                    (
                        s.agent.provider.clone(),
                        s.agent.raw.get("providerAccountId").cloned(),
                        s.agent.status == "running",
                    )
                })
            })
            .flatten()
    });
    let usage = RwSignal::new(None::<Value>);
    let tick = RwSignal::new(0u32);
    let now = RwSignal::new(js_sys::Date::now());
    if let Ok(h) = set_interval_with_handle(
        move || {
            now.try_set(js_sys::Date::now());
            tick.try_update(|t| *t += 1);
        },
        std::time::Duration::from_millis(MAX_AGE_MS),
    ) {
        on_cleanup(move || h.clear());
    }
    Effect::new(move |_| {
        tick.track();
        let Some((provider, account, running)) = key.try_get().flatten() else {
            return;
        };
        if running {
            return;
        }
        let Some(c) = crate::state::get().conn.client() else {
            return;
        };
        let mut fields = Map::new();
        fields.insert("maxAgeMs".into(), json!(MAX_AGE_MS));
        if let Some(a) = account {
            fields.insert("provider".into(), json!(provider));
            fields.insert("providerAccountId".into(), a);
        }
        spawn_local(async move {
            let Ok(r) = ns(&c, "provider.usage.list.request", Value::Object(fields)).await else {
                return;
            };
            let entry = r
                .get("providers")
                .and_then(Value::as_array)
                .and_then(|a| a.iter().find(|x| s(x, "providerId") == provider).cloned())
                .filter(|x| s(x, "status") == "available");
            let _ = usage.try_set(entry);
            let _ = now.try_set(js_sys::Date::now());
        });
    });
    let windows =
        Memo::new(move |_| usage.with(|u| u.as_ref().map(pick_windows).unwrap_or((None, None))));
    view! {
        <span class="usage-meters">
            {move || context.get().map(|(used, max)| {
                let p = (used / max * 100.0).clamp(0.0, 100.0);
                ring(p, "ctx", format!("Context {p:.0}% · {} of {} tokens", ktok(used), ktok(max)))
            })}
            {move || windows.get().0.map(|w| {
                let t = window_title("Session", &w, now.get());
                ring(w.pct, "5h", t)
            })}
            {move || windows.get().1.map(|w| {
                let t = window_title("Weekly", &w, now.get());
                ring(w.pct, "wk", t)
            })}
        </span>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_claude_windows() {
        let p = json!({ "windows": [
            { "id": "five_hour", "label": "Session", "usedPct": 42.4, "resetsAt": "2026-12-08T18:00:00Z" },
            { "id": "weekly", "label": "Weekly", "remainingPct": 82.0 },
        ]});
        let (s, w) = pick_windows(&p);
        assert_eq!(s.unwrap().pct, 42.4);
        let w = w.unwrap();
        assert_eq!(w.pct, 18.0);
        assert_eq!(w.resets_at, None);
    }

    #[test]
    fn missing_windows_are_none() {
        assert_eq!(pick_windows(&json!({ "windows": [] })), (None, None));
    }

    #[test]
    fn until_formats() {
        assert_eq!(until(-1.0), None);
        assert_eq!(until(12.0 * 60_000.0).as_deref(), Some("12m"));
        assert_eq!(
            until((2.0 * 60.0 + 13.0) * 60_000.0).as_deref(),
            Some("2h 13m")
        );
        assert_eq!(
            until((4.0 * 1440.0 + 180.0) * 60_000.0).as_deref(),
            Some("4d 3h")
        );
    }
}
