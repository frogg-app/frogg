//! The usage meter: the open session's context window, its spend so far and the rolling limits
//! (the 5-hour session and the week) of the provider account it runs on, as three small gauges
//! that colour by threshold. Pressing it opens the detail: token counts, cost, every limit window
//! with its reset time, and the provider's other sign-ins. It fills the `usage` slot
//! (`views::chat::usage_slot`): the header and the composer each host one, and only the
//! layout's place (`LayoutDef::usage`) renders. The theme's `meter` variant draws the gauges as
//! rings or bars (styles/usage.css).

use std::time::Duration;

use leptos::prelude::*;
use serde_json::Value;

use crate::components::{Floating, Ico, Icon};
use crate::state::checkout::online;
use crate::state::usage::{store, AccountUsage, ProviderUsage, Window};
use crate::state::usage_meter::{
    fmt_cost, fmt_tokens, fmt_until, pick_limits, session_account, SessionFigures, Tone,
};
use crate::state::{self, Session, Tool};
use crate::theme::layouts::UsagePlace;

/// Background refresh of the provider limits. The daemon caches reads for five minutes and
/// floors forced ones at 30 s, so this never reaches the provider more often than that.
const REFRESH_MS: u64 = 5 * 60_000;

fn thresholds() -> (f64, f64) {
    let prefs = state::get().prefs;
    let warn: f64 = prefs.get("warnPct");
    let crit: f64 = prefs.get("criticalPct");
    (warn, crit)
}

/// "Tue 14:05" for a reset time, with "in 3h 20m" ahead of it.
fn reset_text(iso: Option<&str>) -> Option<String> {
    let t = js_sys::Date::parse(iso?);
    if !t.is_finite() {
        return None;
    }
    let at = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(t));
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let day = DAYS[(at.get_day() as usize) % 7];
    Some(format!(
        "resets {} · {day} {:02}:{:02}",
        fmt_until(t - js_sys::Date::now()),
        at.get_hours(),
        at.get_minutes()
    ))
}

/// The limits for a session: its account's figures when the provider has several sign-ins,
/// else the provider's own.
#[derive(Clone, PartialEq)]
struct Limits {
    usage: Option<ProviderUsage>,
    account: Option<String>,
    others: Vec<AccountUsage>,
}

fn limits_for(provider: &str, pinned: Option<&Value>) -> Limits {
    let u = store();
    let accounts = u
        .accounts
        .with(|m| m.get(provider).cloned().unwrap_or_default());
    if let Some(a) = session_account(&accounts, pinned) {
        let others = accounts.iter().filter(|o| o.id != a.id).cloned().collect();
        return Limits {
            usage: a.usage.clone(),
            account: Some(a.label()),
            others,
        };
    }
    // The provider's own figures belong to another sign-in, so an unlisted account shows none.
    let host = state::get().active_host().unwrap_or_default();
    if state::accounts::of(&host).is_some_and(|h| h.is_unknown(provider, pinned)) {
        return Limits {
            usage: None,
            account: Some(state::accounts::UNKNOWN_ACCOUNT.into()),
            others: accounts,
        };
    }
    let usage = u.providers.with(|p| {
        p.as_ref()
            .and_then(|l| l.iter().find(|p| p.provider_id == provider).cloned())
    });
    Limits {
        account: usage.as_ref().and_then(|u| u.account_email.clone()),
        usage,
        others: accounts,
    }
}

/// One gauge: a ring and a bar share the markup; the theme's `meter` variant shows one.
#[component]
fn Gauge(
    #[prop(into)] label: String,
    pct: Option<f64>,
    tone: Tone,
    /// Hover tooltip (#217): what the ring measures and when it resets.
    #[prop(into)]
    tip: String,
) -> impl IntoView {
    let p = pct.map(|p| p.clamp(0.0, 100.0));
    let glyph: String = label.chars().next().map(String::from).unwrap_or_default();
    let text = p
        .map(|p| format!("{}%", p.round()))
        .unwrap_or_else(|| "—".into());
    view! {
        <span class="um-gauge" data-tone=tone.as_str() data-tip=tip style=format!("--p:{}", p.unwrap_or(0.0))>
            <svg class="um-ring" viewBox="0 0 16 16" aria-hidden="true">
                <circle class="um-track" cx="8" cy="8" r="6.5" pathLength="100" />
                <circle class="um-arc" cx="8" cy="8" r="6.5" pathLength="100" transform="rotate(-90 8 8)" />
            </svg>
            <span class="um-glyph t-mono" aria-hidden="true">{glyph}</span>
            <span class="um-label t-mono">{label}</span>
            <span class="um-bar" aria-hidden="true"><i></i></span>
            <span class="um-pct t-mono">{text}</span>
        </span>
    }
}

/// A detail row: label, a bar, the percentage and a note (reset time, token counts).
#[component]
fn DetailRow(
    #[prop(into)] label: String,
    pct: Option<f64>,
    tone: Tone,
    #[prop(optional, into)] note: Option<String>,
) -> impl IntoView {
    let p = pct.map(|p| p.clamp(0.0, 100.0));
    view! {
        <div class="um-row" data-tone=tone.as_str() style=format!("--p:{}", p.unwrap_or(0.0))>
            <div class="um-row-head">
                <span class="um-row-label">{label}</span>
                <span class="t-mono um-row-pct">{p.map(|p| format!("{}%", p.round())).unwrap_or_else(|| "—".into())}</span>
            </div>
            <span class="um-row-bar" aria-hidden="true"><i></i></span>
            {note.map(|n| view! { <span class="t-mono um-row-note">{n}</span> })}
        </div>
    }
}

fn window_row(w: &Window, warn: f64, crit: f64) -> AnyView {
    let pct = w.used();
    let note = [
        reset_text(w.resets_at.as_deref()),
        reset_text(w.runs_out_at.as_deref()).map(|t| t.replacen("resets", "runs out", 1)),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let tone = Tone::of(pct, warn, crit);
    if note.is_empty() {
        view! { <DetailRow label=w.label.clone() pct=pct tone=tone /> }.into_any()
    } else {
        view! { <DetailRow label=w.label.clone() pct=pct tone=tone note=note /> }.into_any()
    }
}

/// The usage meter for a session. `place` is where this instance sits; it renders only when the
/// active layout puts the meter there.
#[component]
pub fn UsageMeter(session: Memo<Option<Session>>, place: UsagePlace) -> impl IntoView {
    let app = state::get();
    let u = store();
    // Both hosts mount; only the layout's place renders (and refreshes) the meter.
    let here = Memo::new(move |_| app.theme.layout.get().usage == place);
    // Limits load with the meter, refresh in the background, and again when a turn ends.
    Effect::new(move |_| {
        if here.get() && online() {
            u.load(None, true);
        }
    });
    let timer = StoredValue::new_local(
        set_interval_with_handle(
            move || {
                if here.get_untracked() && online() {
                    u.load(Some(REFRESH_MS - 5_000), true);
                }
            },
            Duration::from_millis(REFRESH_MS),
        )
        .ok(),
    );
    on_cleanup(move || {
        if let Some(h) = timer.get_value() {
            h.clear();
        }
    });
    Effect::new(move |prev: Option<bool>| {
        let running = session
            .try_with(|s| s.as_ref().is_some_and(|s| s.agent.status == "running"))
            .unwrap_or(false);
        if prev == Some(true) && !running && here.get_untracked() {
            u.load(Some(30_000), true);
        }
        running
    });

    let figures = Memo::new(move |_| {
        session
            .get()
            .map(|s| SessionFigures::of(&s.agent.raw))
            .unwrap_or_default()
    });
    let limits = Memo::new(move |_| {
        let s = session.get()?;
        Some(limits_for(
            &s.agent.provider,
            s.agent.raw.get("providerAccountId"),
        ))
    });
    let open = RwSignal::new(false);

    let gauges = move || {
        let (warn, crit) = thresholds();
        let f = figures.get();
        let ctx = f.ctx_pct();
        let lim = limits.get();
        let (short, weekly) = lim
            .as_ref()
            .and_then(|l| l.usage.as_ref())
            .map(|p| {
                let (s, w) = pick_limits(p);
                (s.cloned(), w.cloned())
            })
            .unwrap_or((None, None));
        let sp = short.as_ref().and_then(Window::used);
        let wp = weekly.as_ref().and_then(Window::used);
        let tones = (
            Tone::of(ctx, warn, crit),
            Tone::of(sp, warn, crit),
            Tone::of(wp, warn, crit),
        );
        // Any window near its limit (a per-model weekly, say) alerts the whole meter, even when
        // only the 5-hour and weekly gauges are drawn.
        let others = lim
            .as_ref()
            .and_then(|l| l.usage.as_ref())
            .map(|p| {
                p.windows
                    .iter()
                    .fold(Tone::None, |t, w| t.worst(Tone::of(w.used(), warn, crit)))
            })
            .unwrap_or(Tone::None);
        let worst = tones.0.worst(tones.1).worst(tones.2).worst(others);
        // Cost is opt-in (#217): off unless Settings › Usage › Show cost is on.
        let show_cost: bool = app.prefs.get("meterCost");
        let pct_text = |p: Option<f64>| p.map_or("—".to_owned(), |p| format!("{}%", p.round()));
        let ctx_tip = match (f.ctx_used, f.ctx_max) {
            (Some(u), Some(m)) => format!(
                "Context window: {} of {} tokens",
                fmt_tokens(u),
                fmt_tokens(m)
            ),
            _ => format!("Context window: {}", pct_text(ctx)),
        };
        let resets = |w: &Option<Window>| {
            w.as_ref()
                .and_then(|w| w.resets_at.as_deref())
                .map(|r| {
                    let t = js_sys::Date::parse(r);
                    format!(" · resets {}", fmt_until(t - js_sys::Date::now()))
                })
                .unwrap_or_default()
        };
        let short_tip = format!(
            "Session usage: {} of the 5-hour limit{}",
            pct_text(sp),
            resets(&short)
        );
        let week_tip = format!("Weekly usage: {}{}", pct_text(wp), resets(&weekly));
        let mut aria = vec![ctx.map_or("context unknown".to_owned(), |p| {
            format!("context {}%", p.round())
        })];
        aria.extend(sp.map(|p| format!("5-hour limit {}%", p.round())));
        aria.extend(wp.map(|p| format!("weekly limit {}%", p.round())));
        aria.extend(
            f.cost
                .filter(|_| show_cost)
                .map(|c| format!("cost {}", fmt_cost(c))),
        );
        view! {
            <button
                class="um-btn"
                data-tone=worst.as_str()
                aria-haspopup="dialog"
                aria-expanded=move || open.get().to_string()
                aria-label=format!("Usage: {}", aria.join(", "))
                title="Usage"
                on:click=move |_| {
                    let next = !open.get_untracked();
                    open.set(next);
                    if next {
                        u.load(Some(60_000), true);
                    }
                }
            >
                <Gauge label="Ctx" pct=ctx tone=tones.0 tip=ctx_tip />
                {short.is_some().then(|| view! { <Gauge label="Session" pct=sp tone=tones.1 tip=short_tip.clone() /> })}
                {weekly.is_some().then(|| view! { <Gauge label="Week" pct=wp tone=tones.2 tip=week_tip.clone() /> })}
                {f.cost.filter(|_| show_cost).map(|c| view! { <span class="um-cost t-mono">{fmt_cost(c)}</span> })}
            </button>
        }
    };

    let detail = move || {
        let (warn, crit) = thresholds();
        let f = figures.get();
        let lim = limits.get();
        let ctx_note = match (f.ctx_used, f.ctx_max) {
            (Some(u), Some(m)) => Some(format!("{} of {} tokens", fmt_tokens(u), fmt_tokens(m))),
            _ => None,
        };
        let spend_head = if f.whole_session {
            match f.turns {
                Some(1.0) => "This session · 1 turn".to_owned(),
                Some(t) => format!("This session · {t} turns"),
                None => "This session".to_owned(),
            }
        } else {
            "Last turn".to_owned()
        };
        let stat = |label: &'static str, v: Option<String>| {
            v.map(|v| {
                view! {
                    <div class="um-stat">
                        <span class="um-stat-label">{label}</span>
                        <span class="t-mono um-stat-v">{v}</span>
                    </div>
                }
            })
        };
        let provider = lim.as_ref().and_then(|l| l.usage.clone());
        let plan = provider
            .as_ref()
            .map(|p| {
                [
                    Some(p.name()),
                    lim.as_ref().and_then(|l| l.account.clone()),
                    p.plan_label.clone(),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ")
            })
            .unwrap_or_else(|| "Plan limits".into());
        let windows = provider.as_ref().map(|p| {
            let (s, w) = pick_limits(p);
            let mut first: Vec<&Window> = s.into_iter().chain(w).collect();
            let rest: Vec<&Window> = p
                .windows
                .iter()
                .filter(|x| !first.iter().any(|f| f.id == x.id))
                .collect();
            first.extend(rest);
            first
                .into_iter()
                .map(|w| window_row(w, warn, crit))
                .collect_view()
        });
        let limits_state = match provider.as_ref() {
            None if u.providers.with(|p| p.is_none()) => Some("loading…".to_owned()),
            None => Some("This provider reports no plan limits.".to_owned()),
            Some(p) if p.error.is_some() => p.error.clone(),
            Some(p) if p.windows.is_empty() => Some("No limit windows reported.".to_owned()),
            _ => None,
        };
        let others = lim.map(|l| l.others).unwrap_or_default();
        view! {
            <div class="um-pop">
                <div class="t-label menu-head">"Context window"</div>
                {match ctx_note {
                    Some(n) => view! { <DetailRow label="Used" pct=f.ctx_pct() tone=Tone::of(f.ctx_pct(), warn, crit) note=n /> }.into_any(),
                    None => view! { <span class="um-empty">"Reported after the first turn."</span> }.into_any(),
                }}
                <div class="t-label menu-head">{spend_head}</div>
                <div class="um-stats">
                    {stat("Tokens", f.tokens().map(fmt_tokens))}
                    {stat("Input", f.input.map(fmt_tokens))}
                    {stat("Cached", f.cached.map(fmt_tokens))}
                    {stat("Output", f.output.map(fmt_tokens))}
                    {stat("Cost", f.cost.map(fmt_cost))}
                </div>
                {(f.tokens().is_none() && f.cost.is_none()).then(|| view! { <span class="um-empty">"No spend reported yet."</span> })}
                <div class="t-label menu-head">{plan}</div>
                {windows}
                {limits_state.map(|s| view! { <span class="um-empty">{s}</span> })}
                {(!others.is_empty()).then(|| view! {
                    <div class="t-label menu-head">"Other accounts"</div>
                    {others.into_iter().map(|a| {
                        let (s, w) = a.usage.as_ref().map(|p| {
                            let (s, w) = pick_limits(p);
                            (s.and_then(Window::used), w.and_then(Window::used))
                        }).unwrap_or((None, None));
                        let pct = |v: Option<f64>| v.map(|p| format!("{}%", p.round())).unwrap_or_else(|| "—".into());
                        view! {
                            <div class="um-acct">
                                <span class="um-acct-name">{a.label()}</span>
                                <span class="t-mono" data-tone=Tone::of(s, warn, crit).as_str()>{format!("5h {}", pct(s))}</span>
                                <span class="t-mono" data-tone=Tone::of(w, warn, crit).as_str()>{format!("wk {}", pct(w))}</span>
                            </div>
                        }
                    }).collect_view()}
                })}
                <button class="um-link t-mono" on:click=move |_| {
                    open.set(false);
                    app.ui.set_tool(Tool::Usage);
                }>
                    "All providers"<Icon ico=Ico::ChevronRight size=12.0 />
                </button>
            </div>
        }
    };

    move || {
        (here.get() && session.with(Option::is_some)).then(|| {
            view! {
                <span class=format!("usage-meter um-{}", place.as_str())>
                    {gauges}
                    <Floating
                        open=open
                        on_close=Callback::new(move |_| open.set(false))
                        up=place == UsagePlace::Composer
                        align_right=place == UsagePlace::Header
                        min_width=320.0
                        sheet_on_phone=true
                        class="menu um-floating"
                    >
                        {detail}
                    </Floating>
                </span>
            }
        })
    }
}
