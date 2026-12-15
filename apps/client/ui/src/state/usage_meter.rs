//! The figures behind the usage meter (`shell::usage_meter`): the open session's context window
//! and spend, and the rolling limits of the provider account it runs on. Pure functions, so the
//! picking, tones and wording are unit tested without a browser.

use serde_json::Value;

use super::usage::{AccountUsage, ProviderUsage, Window};

/// A meter's level against the device's warning and critical thresholds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// No figure.
    None,
    Ok,
    Warn,
    Crit,
}

impl Tone {
    pub fn of(pct: Option<f64>, warn: f64, crit: f64) -> Self {
        match pct {
            None => Tone::None,
            Some(p) if p >= crit => Tone::Crit,
            Some(p) if p >= warn => Tone::Warn,
            Some(_) => Tone::Ok,
        }
    }

    /// `data-tone` on a meter; themes style `[data-tone="crit"]`.
    pub fn as_str(self) -> &'static str {
        match self {
            Tone::None => "none",
            Tone::Ok => "ok",
            Tone::Warn => "warn",
            Tone::Crit => "crit",
        }
    }

    pub fn worst(self, other: Self) -> Self {
        let rank = |t: Self| match t {
            Tone::None => 0,
            Tone::Ok => 1,
            Tone::Warn => 2,
            Tone::Crit => 3,
        };
        if rank(other) > rank(self) {
            other
        } else {
            self
        }
    }
}

/// The open session's context and spend, from its agent snapshot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionFigures {
    pub ctx_used: Option<f64>,
    pub ctx_max: Option<f64>,
    pub input: Option<f64>,
    pub cached: Option<f64>,
    pub output: Option<f64>,
    pub cost: Option<f64>,
    pub turns: Option<f64>,
    /// The tokens are the whole session's (`sessionUsage`); false means only the last turn's
    /// (`lastUsage`, a daemon without session totals).
    pub whole_session: bool,
}

impl SessionFigures {
    pub fn of(raw: &Value) -> Self {
        let last = raw.get("lastUsage");
        let total = raw.get("sessionUsage").filter(|v| v.is_object());
        let num = |v: Option<&Value>, k: &str| v.and_then(|v| v.get(k)).and_then(Value::as_f64);
        let src = total.or(last);
        Self {
            ctx_used: num(last, "contextWindowUsedTokens"),
            ctx_max: num(last, "contextWindowMaxTokens").filter(|m| *m > 0.0),
            input: num(src, "inputTokens"),
            cached: num(src, "cachedInputTokens"),
            output: num(src, "outputTokens"),
            cost: num(src, "totalCostUsd"),
            turns: num(total, "turns"),
            whole_session: total.is_some(),
        }
    }

    pub fn ctx_pct(&self) -> Option<f64> {
        Some((self.ctx_used? / self.ctx_max? * 100.0).clamp(0.0, 100.0))
    }

    pub fn tokens(&self) -> Option<f64> {
        match (self.input, self.output) {
            (None, None) => None,
            (i, o) => Some(i.unwrap_or(0.0) + o.unwrap_or(0.0)),
        }
    }
}

/// The two rolling limits a plan meters: the short session window (Claude's 5-hour, Codex's
/// primary) and the weekly one. Other windows (per-model weeklies, code review) stay in the
/// popover's full list.
pub fn pick_limits(p: &ProviderUsage) -> (Option<&Window>, Option<&Window>) {
    let short = p
        .windows
        .iter()
        .find(|w| matches!(w.id.as_str(), "five_hour" | "session" | "primary" | "5h"))
        .or_else(|| {
            p.windows
                .iter()
                .find(|w| w.label.eq_ignore_ascii_case("session"))
        });
    let weekly = p
        .windows
        .iter()
        .find(|w| matches!(w.id.as_str(), "weekly" | "seven_day" | "secondary"))
        .or_else(|| p.windows.iter().find(|w| w.label.starts_with("Weekly")));
    (short, weekly)
}

/// Which sign-in a session runs on: its pinned account (`providerAccountId` a string), the
/// primary config dir (pinned `null`), or the provider's active account (absent).
pub fn session_account<'a>(
    accounts: &'a [AccountUsage],
    pinned: Option<&Value>,
) -> Option<&'a AccountUsage> {
    match pinned {
        None => accounts.iter().find(|a| a.is_active),
        Some(Value::String(id)) => accounts.iter().find(|a| &a.id == id),
        Some(_) => accounts
            .iter()
            .find(|a| a.id.starts_with("default:") || a.id.starts_with("__")),
    }
}

/// "1.2M", "48K", "730".
pub fn fmt_tokens(n: f64) -> String {
    if n >= 999_500.0 {
        format!("{:.1}M", n / 1_000_000.0)
    } else if n >= 1000.0 {
        format!("{}K", (n / 1000.0).round())
    } else {
        format!("{}", n.round())
    }
}

/// "$0.42", "$12.30", "<$0.01".
pub fn fmt_cost(usd: f64) -> String {
    if usd > 0.0 && usd < 0.01 {
        "<$0.01".into()
    } else {
        format!("${usd:.2}")
    }
}

/// "in 3h 20m", "in 2d 4h", "now", from milliseconds until the reset.
pub fn fmt_until(ms: f64) -> String {
    let m = (ms / 60_000.0).round() as i64;
    if m <= 0 {
        "now".into()
    } else if m < 60 {
        format!("in {m}m")
    } else if m < 1440 {
        let (h, r) = (m / 60, m % 60);
        if r == 0 {
            format!("in {h}h")
        } else {
            format!("in {h}h {r}m")
        }
    } else {
        let (d, h) = (m / 1440, (m % 1440) / 60);
        if h == 0 {
            format!("in {d}d")
        } else {
            format!("in {d}d {h}h")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn window(id: &str, label: &str, used: f64) -> Window {
        Window {
            id: id.into(),
            label: label.into(),
            used_pct: Some(used),
            remaining_pct: None,
            resets_at: None,
            runs_out_at: None,
        }
    }

    fn usage(windows: Vec<Window>) -> ProviderUsage {
        ProviderUsage {
            provider_id: "claude".into(),
            display_name: None,
            status: "available".into(),
            error: None,
            account_email: None,
            plan_label: None,
            windows,
            balances: None,
            source_label: None,
            fetched_at: None,
        }
    }

    #[test]
    fn tone_follows_thresholds() {
        assert_eq!(Tone::of(None, 70.0, 90.0), Tone::None);
        assert_eq!(Tone::of(Some(10.0), 70.0, 90.0), Tone::Ok);
        assert_eq!(Tone::of(Some(70.0), 70.0, 90.0), Tone::Warn);
        assert_eq!(Tone::of(Some(95.0), 70.0, 90.0), Tone::Crit);
        assert_eq!(Tone::Ok.worst(Tone::Crit), Tone::Crit);
        assert_eq!(Tone::Warn.worst(Tone::None), Tone::Warn);
    }

    #[test]
    fn picks_claude_and_codex_windows() {
        let claude = usage(vec![
            window("weekly_opus", "Weekly · Opus", 80.0),
            window("five_hour", "Session", 12.0),
            window("weekly", "Weekly", 40.0),
        ]);
        let (s, w) = pick_limits(&claude);
        assert_eq!(s.map(|w| w.id.as_str()), Some("five_hour"));
        assert_eq!(w.map(|w| w.id.as_str()), Some("weekly"));
        let codex = usage(vec![
            window("session", "Session", 5.0),
            window("code_review", "Code review", 1.0),
        ]);
        let (s, w) = pick_limits(&codex);
        assert_eq!(s.map(|w| w.id.as_str()), Some("session"));
        assert!(w.is_none());
    }

    #[test]
    fn session_figures_prefer_totals() {
        let raw = json!({
            "lastUsage": {"inputTokens": 10, "outputTokens": 2, "contextWindowUsedTokens": 50000, "contextWindowMaxTokens": 200000, "totalCostUsd": 0.1},
            "sessionUsage": {"inputTokens": 900, "cachedInputTokens": 400, "outputTokens": 100, "totalCostUsd": 1.5, "turns": 4}
        });
        let f = SessionFigures::of(&raw);
        assert!(f.whole_session);
        assert_eq!(f.ctx_pct(), Some(25.0));
        assert_eq!(f.tokens(), Some(1000.0));
        assert_eq!(f.cost, Some(1.5));
        assert_eq!(f.turns, Some(4.0));
        let old = SessionFigures::of(&json!({"lastUsage": {"inputTokens": 10}}));
        assert!(!old.whole_session);
        assert_eq!(old.tokens(), Some(10.0));
        assert_eq!(old.ctx_pct(), None);
        assert_eq!(SessionFigures::of(&json!({})).tokens(), None);
    }

    #[test]
    fn account_follows_the_pin() {
        let acct = |id: &str, active: bool| AccountUsage {
            id: id.into(),
            name: id.into(),
            is_active: active,
            authenticated: true,
            color: None,
            usage: None,
            error: None,
        };
        let list = vec![acct("default:claude", false), acct("work", true)];
        assert_eq!(
            session_account(&list, None).map(|a| a.id.as_str()),
            Some("work")
        );
        assert_eq!(
            session_account(&list, Some(&json!(null))).map(|a| a.id.as_str()),
            Some("default:claude")
        );
        assert_eq!(
            session_account(&list, Some(&json!("work"))).map(|a| a.id.as_str()),
            Some("work")
        );
        assert!(session_account(&list, Some(&json!("gone"))).is_none());
    }

    #[test]
    fn formats() {
        assert_eq!(fmt_tokens(730.0), "730");
        assert_eq!(fmt_tokens(48_200.0), "48K");
        assert_eq!(fmt_tokens(1_240_000.0), "1.2M");
        assert_eq!(fmt_cost(0.004), "<$0.01");
        assert_eq!(fmt_cost(12.3), "$12.30");
        assert_eq!(fmt_until(-5.0), "now");
        assert_eq!(fmt_until(25.0 * 60_000.0), "in 25m");
        assert_eq!(fmt_until(200.0 * 60_000.0), "in 3h 20m");
        assert_eq!(fmt_until(3.0 * 1440.0 * 60_000.0), "in 3d");
    }
}
