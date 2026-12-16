//! Release notes in the app: the update prompt's "What's new" sheet and About → Version
//! history. Both read `CHANGELOG.next.md` from the `frogg-next` branch at runtime, so an
//! update prompt shows notes for versions newer than this build.

use leptos::prelude::*;

use crate::components::{Button, ButtonKind, Ico, Icon, Sheet};
use crate::native;
use crate::views::settings::kit::*;

const REPO: &str = "frogg-app/frogg";
const REF: &str = "frogg-next";
const PATH: &str = "CHANGELOG.next.md";

pub fn source_url() -> String {
    format!("https://raw.githubusercontent.com/{REPO}/{REF}/{PATH}")
}

/// Version history lists this many versions, then links to the full changelog.
pub const HISTORY_LIMIT: usize = 10;

/// The full changelog. A GitHub blob for now; frogg-app/frogg#229 tracks a changelog web page.
pub fn web_url() -> String {
    format!("https://github.com/{REPO}/blob/{REF}/{PATH}")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// `None` for an Unreleased section.
    pub version: Option<String>,
    pub date: Option<String>,
    pub notes: String,
}

pub fn normalize(v: &str) -> &str {
    let v = v.trim();
    v.strip_prefix('v')
        .or_else(|| v.strip_prefix('V'))
        .unwrap_or(v)
}

fn parse_heading(title: &str) -> Option<(Option<String>, Option<String>)> {
    if title.eq_ignore_ascii_case("unreleased") {
        return Some((None, None));
    }
    let (ver, date) = match title.split_once(['—', '–']) {
        Some((v, d)) => (
            v.trim(),
            Some(d.trim().to_owned()).filter(|d| !d.is_empty()),
        ),
        None => (title.trim(), None),
    };
    let ver = normalize(ver);
    let core = ver.split('-').next().unwrap_or("");
    let ok = core.split('.').count() == 3
        && core
            .split('.')
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    ok.then(|| (Some(ver.to_owned()), date))
}

/// Markdown treats hard-wrapped prose as one line; the renderer keeps the breaks, so join a
/// wrapped line onto the one before it. List items (nested too), headings and fences stay.
fn unwrap(lines: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut fence = false;
    for line in lines {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = !fence;
        }
        let block = t.starts_with("- ")
            || t.starts_with("* ")
            || t.starts_with('#')
            || t.starts_with('>')
            || t.starts_with('|')
            || t.starts_with("```")
            || t.starts_with("~~~");
        match out.last_mut() {
            Some(prev)
                if !fence
                    && !prev.trim().is_empty()
                    && !t.is_empty()
                    && !block
                    && !prev.trim_start().starts_with("```") =>
            {
                prev.push(' ');
                prev.push_str(t);
            }
            _ => out.push((*line).to_owned()),
        }
    }
    out
}

/// `## <version> — <date>` sections, newest first, plus an optional `## Unreleased`.
pub fn parse(md: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut cur: Option<(Option<String>, Option<String>, Vec<&str>)> = None;
    let mut flush = |cur: &mut Option<(Option<String>, Option<String>, Vec<&str>)>| {
        if let Some((version, date, lines)) = cur.take() {
            let notes = unwrap(&lines).join("\n").trim().to_owned();
            if !notes.is_empty() {
                entries.push(Entry {
                    version,
                    date,
                    notes,
                });
            }
        }
    };
    for line in md.lines() {
        if let Some(title) = line.strip_prefix("## ") {
            flush(&mut cur);
            cur = parse_heading(title.trim()).map(|(v, d)| (v, d, Vec::new()));
            continue;
        }
        if let Some((_, _, lines)) = cur.as_mut() {
            lines.push(line);
        }
    }
    flush(&mut cur);
    entries
}

/// The notes for `version`; a version without its own section gets Unreleased (`exact` false).
pub fn find<'a>(entries: &'a [Entry], version: &str) -> Option<(&'a Entry, bool)> {
    let want = normalize(version);
    entries
        .iter()
        .find(|e| e.version.as_deref() == Some(want))
        .map(|e| (e, true))
        .or_else(|| {
            entries
                .iter()
                .find(|e| e.version.is_none())
                .map(|e| (e, false))
        })
}

type Loaded = Option<Result<Vec<Entry>, String>>;

thread_local! {
    static STORE: std::cell::Cell<Option<RwSignal<Loaded>>> = const { std::cell::Cell::new(None) };
    static SHEET: std::cell::Cell<Option<RwSignal<bool>>> = const { std::cell::Cell::new(None) };
}

fn root_signal<T: Send + Sync + 'static>(init: T) -> RwSignal<T> {
    let owner = crate::state::app_root();
    let s = owner.with(|| RwSignal::new(init));
    std::mem::forget(owner);
    s
}

/// The shared changelog, fetched on first use; `reload` fetches again (Retry).
pub fn changelog() -> RwSignal<Loaded> {
    if let Some(s) = STORE.with(|c| c.get()) {
        return s;
    }
    let s = root_signal(None);
    STORE.with(|c| c.set(Some(s)));
    reload();
    s
}

pub fn reload() {
    let s = changelog();
    s.set(None);
    leptos::task::spawn_local(async move {
        s.set(Some(fetch().await.map(|t| parse(&t))));
    });
}

/// Whether the update notes sheet is open.
pub fn notes_sheet() -> RwSignal<bool> {
    if let Some(s) = SHEET.with(|c| c.get()) {
        return s;
    }
    let s = root_signal(false);
    SHEET.with(|c| c.set(Some(s)));
    s
}

#[cfg(target_arch = "wasm32")]
async fn fetch() -> Result<String, String> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    let window = web_sys::window().ok_or("no window")?;
    let res = JsFuture::from(window.fetch_with_str(&source_url()))
        .await
        .map_err(|_| "network error".to_owned())?
        .dyn_into::<web_sys::Response>()
        .map_err(|_| "bad response".to_owned())?;
    if !res.ok() {
        return Err(format!("HTTP {}", res.status()));
    }
    JsFuture::from(res.text().map_err(|_| "bad body".to_owned())?)
        .await
        .ok()
        .and_then(|t| t.as_string())
        .ok_or_else(|| "bad body".to_owned())
}

#[cfg(not(target_arch = "wasm32"))]
async fn fetch() -> Result<String, String> {
    Err("not available off the web".to_owned())
}

/// Loading, failed (with Retry) or empty, for either surface.
fn status_view(loaded: &Loaded, loading: &'static str, failed: &'static str) -> AnyView {
    match loaded {
        None => view! { <span class="set-row-hint">{loading}</span> }.into_any(),
        Some(Err(e)) => view! {
            <div class="cl-failed">
                <span class="set-err t-mono" role="alert">{format!("{failed} ({e})")}</span>
                <Button label="Retry" on_press=Callback::new(|_| reload()) />
            </div>
        }
        .into_any(),
        Some(Ok(_)) => {
            view! { <span class="set-row-hint">"No release notes found."</span> }.into_any()
        }
    }
}

/// "What's new in <version>": the offered version's notes, Install, and View on web. Mount
/// once at the app root; open it with [`notes_sheet`].
#[component]
pub fn UpdateNotesSheet() -> impl IntoView {
    let open = notes_sheet();
    let state = native::updates();
    let loaded = changelog();
    let version = Signal::derive(move || state.get().and_then(|s| s.latest_version));
    let title = move || match version.get() {
        Some(v) => format!("What's new in {v}"),
        None => "What's new".to_owned(),
    };
    let install = move || {
        open.set(false);
        let s = state.get_untracked().unwrap_or_default();
        leptos::task::spawn_local(async move {
            let r = if s.status == "ready" {
                native::update_install().await
            } else {
                native::update_download().await
            };
            if let Err(e) = r {
                crate::state::get().toasts.push(
                    crate::shell::toast::Toast::new(
                        crate::shell::toast::ToastKind::Error,
                        "Update failed",
                    )
                    .detail(e),
                );
            }
        });
    };
    let install_label = move || match state.get().map(|s| (s.status, s.mode)) {
        Some((st, m)) if st == "ready" && m == "apk" => "Install",
        Some((st, _)) if st == "ready" => "Restart to update",
        _ => "Download",
    };
    view! {
        <Sheet open=open on_close=Callback::new(move |_| open.set(false)) width=620.0>
            <div class="cl-sheet" data-testid="update-notes-sheet">
                <div class="sheet-head">
                    <span class="t-display sheet-title">{title}</span>
                    <button class="icon-btn" aria-label="Close" on:click=move |_| open.set(false)>
                        <Icon ico=Ico::X size=16.0 />
                    </button>
                </div>
                <div class="cl-sheet-body">
                    {move || {
                        let l = loaded.get();
                        let found = match (&l, version.get()) {
                            (Some(Ok(es)), Some(v)) => find(es, &v).map(|(e, x)| (e.notes.clone(), x)),
                            (Some(Ok(es)), None) => es.first().map(|e| (e.notes.clone(), true)),
                            _ => None,
                        };
                        match found {
                            Some((notes, exact)) => view! {
                                {(!exact).then(|| view! {
                                    <p class="set-note">{format!("{} has no notes of its own yet. These are the latest changes.", version.get().unwrap_or_default())}</p>
                                })}
                                <div class="cl-notes"><frogg_render::Markdown text=notes /></div>
                            }.into_any(),
                            None => status_view(&l, "Loading release notes…", "Couldn't load the release notes"),
                        }
                    }}
                </div>
                <div class="cl-sheet-foot">
                    <a class="cl-link" href="#" on:click=move |ev| { ev.prevent_default(); native::open_external(&web_url()); }>"View on web"</a>
                    <Button kind=ButtonKind::Primary label=Signal::derive(move || install_label().to_owned()) on_press=Callback::new(move |_| install()) />
                </div>
            </div>
        </Sheet>
    }
}

#[component]
fn VersionRow(entry: Entry, current: bool, expanded: bool) -> impl IntoView {
    let open = RwSignal::new(expanded);
    let id = entry
        .version
        .clone()
        .unwrap_or_else(|| "unreleased".to_owned());
    let label = entry
        .version
        .clone()
        .unwrap_or_else(|| "Unreleased".to_owned());
    let notes = entry.notes.clone();
    view! {
        <div class="cl-row" data-testid=format!("version-history-entry-{id}")>
            <button
                class="cl-head"
                aria-expanded=move || open.get().to_string()
                data-testid=format!("version-history-toggle-{id}")
                on:click=move |_| open.update(|o| *o = !*o)
            >
                <span class="cl-chev" class:open=move || open.get()><Icon ico=Ico::ChevronRight size=14.0 /></span>
                <span class="cl-ver">{label}</span>
                {current.then(|| view! { <span class="cl-badge" data-testid="version-history-current">"Current"</span> })}
                <span class="cl-date">{entry.date.clone().unwrap_or_default()}</span>
            </button>
            <Show when=move || open.get()>
                <div class="cl-notes cl-body"><frogg_render::Markdown text=notes.clone() /></div>
            </Show>
        </div>
    }
}

/// About → Version history: one collapsible row per version, newest first; the running
/// version (or else the newest) starts open.
#[component]
pub fn VersionHistory(on_back: Callback<()>) -> impl IntoView {
    let loaded = changelog();
    let mine = env!("CARGO_PKG_VERSION");
    view! {
        <div class="cl-toolbar">
            <Button label="Back to About" on_press=on_back />
            <Button label="View on web" on_press=Callback::new(|_| native::open_external(&web_url())) />
        </div>
        <Section title="Version history">
            {move || match loaded.get() {
                Some(Ok(es)) if !es.is_empty() => {
                    let has_current = es.iter().take(HISTORY_LIMIT).any(|e| e.version.as_deref() == Some(normalize(mine)));
                    let more = es.len() > HISTORY_LIMIT;
                    let rows = es.into_iter().take(HISTORY_LIMIT).enumerate().map(|(i, e)| {
                        let current = e.version.as_deref() == Some(normalize(mine));
                        let expanded = if has_current { current } else { i == 0 };
                        view! { <VersionRow entry=e current=current expanded=expanded /> }
                    }).collect_view();
                    view! {
                        {rows}
                        {more.then(|| view! {
                            <Row label="Full changelog" hint="Every earlier version">
                                <Button label="Open" on_press=Callback::new(|_| native::open_external(&web_url())) />
                            </Row>
                        })}
                    }.into_any()
                }
                other => view! { <Block>{status_view(&other, "Loading version history…", "Couldn't load the version history")}</Block> }.into_any(),
            }}
        </Section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# Changelog\n\n## Unreleased\n\n- Soon.\n\n## 1.7.3-next.5 — 2026-12-16\n\n- Mention agents.\n  - Chips open them.\n- Long line\n  wrapped.\n\n## Not a version\n\nignored\n\n## 1.6.14-next.16 — 2026-11-18\n\n- Menus.\n\n## 1.0.0\n";

    #[test]
    fn parses_sections_nested_bullets_and_wraps() {
        let es = parse(SAMPLE);
        assert_eq!(es.len(), 3);
        assert_eq!(es[0].version, None);
        assert_eq!(es[1].version.as_deref(), Some("1.7.3-next.5"));
        assert_eq!(es[1].date.as_deref(), Some("2026-12-16"));
        assert_eq!(
            es[1].notes,
            "- Mention agents.\n  - Chips open them.\n- Long line wrapped."
        );
        assert_eq!(es[2].version.as_deref(), Some("1.6.14-next.16"));
    }

    #[test]
    fn finds_exact_or_falls_back_to_unreleased() {
        let es = parse(SAMPLE);
        assert_eq!(
            find(&es, "v1.7.3-next.5").map(|(e, x)| (e.version.clone(), x)),
            Some((Some("1.7.3-next.5".into()), true))
        );
        assert_eq!(find(&es, "9.9.9").map(|(_, x)| x), Some(false));
        assert!(find(&es[1..], "9.9.9").is_none());
    }
}
