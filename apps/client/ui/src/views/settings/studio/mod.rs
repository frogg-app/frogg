//! The theme studio (Settings → Appearance → Create a theme): describe a theme or set it by hand,
//! and see it on a separate page with sample data (`state::preview`) in a frame. The running app
//! keeps its look until the draft is saved.

pub mod ai;

use std::cell::Cell;
use std::time::Duration;

use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::{closure::Closure, JsCast, JsValue};

use crate::components::{Button, ButtonKind, Ico, Icon, Seg, Select, SelectOption};
use crate::shell::toast::{Toast, ToastKind};
use crate::state::preview::{Found, Report, Show as ShowTheme};
use crate::theme::layouts::{self, LayoutSpec, LAYOUTS};
use crate::theme::themes::{self, is_hex, ThemeSpec, OVERRIDABLE};
use crate::theme::{checks, ThemeChoice};
use crate::views::settings::kit::{opts, TextField};
use crate::views::settings::pages::you::token_hint;

/// A theme being made: its spec, and its own layout when it doesn't use a built-in one.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub theme: ThemeSpec,
    pub layout: Option<LayoutSpec>,
}

impl Draft {
    /// A copy of a theme (one of the user's own: that theme itself, to edit).
    pub fn from_choice(choice: &ThemeChoice) -> Self {
        let mut theme = themes::export_spec(choice);
        let first = theme.layouts.first().cloned().unwrap_or_default();
        let layout = std::mem::take(&mut theme.custom_layouts)
            .into_iter()
            .find(|l| l.id == first)
            .map(|l| ai::own_layout(l, &theme));
        // A plugin's or another theme's own layouts don't come along, only the one in use.
        theme.layouts.retain(|l| LAYOUTS.iter().any(|b| b.id == l));
        Self { theme, layout }
    }

    pub fn from_theme(id: &str) -> Self {
        Self::from_choice(&ThemeChoice {
            id: id.to_owned(),
            ..Default::default()
        })
    }

    /// The theme as it is saved, shared and previewed: with its layout, first in its list.
    pub fn bundle(&self) -> ThemeSpec {
        let mut t = self.theme.clone();
        t.custom_layouts = self.layout.iter().cloned().collect();
        if let Some(l) = &self.layout {
            t.layouts.retain(|x| *x != l.id);
            t.layouts.insert(0, l.id.clone());
        }
        t
    }

    /// The built-in layout in use, when the draft has none of its own.
    fn builtin_layout(&self) -> &str {
        self.theme.layouts.first().map_or("classic", String::as_str)
    }

    fn use_layout(&mut self, id: &str) {
        self.layout = None;
        self.theme.layouts.retain(|l| l != id);
        self.theme.layouts.insert(0, id.to_owned());
    }

    /// The layout's values as they stand, whichever kind it is.
    fn layout_values(&self) -> LayoutSpec {
        let def = match &self.layout {
            Some(l) => layouts::from_spec("draft", l, |_| ""),
            None => *layouts::find_layout(self.builtin_layout()).unwrap_or(&layouts::CLASSIC),
        };
        layouts::to_spec(&def)
    }

    /// Changes one layout value; a built-in layout becomes the draft's own first.
    fn arrange(&mut self, key: &str, v: serde_json::Value) {
        if self.layout.is_none() {
            let mut l = self.layout_values();
            l.label = format!("{} layout", self.theme.label);
            l.description = String::new();
            self.layout = Some(ai::own_layout(l, &self.theme));
        }
        if let Some(l) = &mut self.layout {
            l.values.insert(key.to_owned(), v);
        }
    }
}

#[derive(Clone, Copy)]
struct Studio {
    open: RwSignal<bool>,
    draft: RwSignal<Draft>,
    /// Earlier drafts, oldest first, each with what was changed from it.
    past: RwSignal<Vec<(String, Draft)>>,
}

thread_local! {
    static STUDIO: Cell<Option<Studio>> = const { Cell::new(None) };
}

fn studio() -> Studio {
    if let Some(s) = STUDIO.with(Cell::get) {
        return s;
    }
    let owner = crate::state::app_root();
    let s = owner.with(|| Studio {
        open: RwSignal::new(false),
        draft: RwSignal::new(Draft::from_theme(themes::DEFAULT_THEME_ID)),
        past: RwSignal::new(Vec::new()),
    });
    std::mem::forget(owner);
    STUDIO.with(|c| c.set(Some(s)));
    s
}

/// Opens the studio on a draft left unsaved, else on the active theme.
pub fn open() {
    let s = studio();
    if s.past.with_untracked(Vec::is_empty) {
        let choice = crate::state::get().theme.choice.get_untracked();
        s.draft.set(Draft::from_choice(&choice));
    }
    s.open.set(true);
}

/// Opens the studio on one of the user's themes, by its full id.
pub fn edit(id: &str) {
    let s = studio();
    s.past.set(Vec::new());
    s.draft.set(Draft::from_theme(id));
    s.open.set(true);
}

const MAX_PAST: usize = 60;

impl Studio {
    /// Changes the draft. Changes to the same thing in a row undo as one.
    fn change(&self, what: &str, f: impl FnOnce(&mut Draft)) {
        let was = self.draft.get_untracked();
        let mut now = was.clone();
        f(&mut now);
        if now == was {
            return;
        }
        self.past.update(|p| {
            if p.last().is_none_or(|(w, _)| w != what) {
                p.push((what.to_owned(), was));
                if p.len() > MAX_PAST {
                    p.remove(0);
                }
            }
        });
        self.draft.set(now);
    }

    fn undo(&self) {
        let mut last = None;
        self.past.update(|p| last = p.pop());
        if let Some((_, d)) = last {
            self.draft.set(d);
        }
    }
}

/// An id from a label: lowercase words joined by dashes.
fn slug(label: &str) -> String {
    let s: String = label
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' })
        .collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join("-");
    s.chars().take(40).collect()
}

#[component]
pub fn ThemeStudio() -> impl IntoView {
    let s = studio();
    view! {
        <Show when=move || s.open.get()>
            <StudioWindow />
        </Show>
    }
}

/// Preview sizes: (id, label, width, height).
const SCREENS: &[(&str, &str, f64, f64)] = &[
    ("desktop", "Desktop", 1440.0, 900.0),
    ("tablet", "Tablet", 1000.0, 760.0),
    ("phone", "Phone", 390.0, 780.0),
];

#[component]
fn StudioWindow() -> impl IntoView {
    let app = crate::state::get();
    let s = studio();
    let found = RwSignal::new(None::<Vec<Found>>);
    // Phones show one half at a time.
    let side = RwSignal::new("edit".to_owned());
    let faint = Memo::new(move |_| s.draft.with(|d| checks::contrast_of(&d.theme)));
    let broken = Memo::new(move |_| {
        found.with(|f| {
            f.iter()
                .flatten()
                .filter(|x| !x.ok)
                .map(|x| x.text.clone())
                .collect::<Vec<_>>()
        })
    });
    let checked = Memo::new(move |_| found.with(|f| f.as_ref().is_some_and(|f| !f.is_empty())));
    let good = Memo::new(move |_| {
        checked.get() && faint.with(Vec::is_empty) && broken.with(Vec::is_empty)
    });
    let close = move || s.open.set(false);
    let save = Callback::new(move |_| {
        let mut d = s.draft.get_untracked();
        // A copy that got a name of its own gets an id to match, unless it edits a saved theme.
        let saved = crate::theme::user_themes()
            .iter()
            .any(|t| t.id == d.theme.id);
        let id = slug(&d.theme.label);
        if !saved && !id.is_empty() {
            let taken = |id: &str| crate::theme::user_themes().iter().any(|t| t.id == id);
            d.theme.id = (2..)
                .map(|n| format!("{id}-{n}"))
                .fold_first_free(id.clone(), taken);
            d.layout = d.layout.take().map(|l| ai::own_layout(l, &d.theme));
        }
        match app.theme.save_user_theme(d.bundle()) {
            Ok(label) => {
                s.past.set(Vec::new());
                s.open.set(false);
                app.toasts
                    .push(Toast::new(ToastKind::Ok, format!("Using {label}")));
            }
            Err(e) => {
                app.toasts.push(Toast::new(ToastKind::Error, e));
            }
        }
    });
    let copy = Callback::new(move |_| {
        let json =
            serde_json::to_string_pretty(&s.draft.get_untracked().bundle()).unwrap_or_default();
        spawn_local(async move {
            let t = match crate::native::clipboard_write(&json).await {
                Ok(()) => Toast::new(ToastKind::Ok, "Copied the theme".to_owned()),
                Err(e) => Toast::new(ToastKind::Error, format!("Couldn't copy: {e}")),
            };
            app.toasts.push(t);
        });
    });
    let esc = window_event_listener(leptos::ev::keydown, move |e| {
        if e.key() == "Escape" && !e.default_prevented() {
            close();
        }
    });
    on_cleanup(move || esc.remove());
    view! {
        <div class="studio m-enter" role="dialog" aria-modal="true" aria-label="Theme studio" data-side-shown=move || side.get()>
            <header class="studio-head">
                <button class="icon-btn" aria-label="Close" on:click=move |_| close()>
                    <Icon ico=Ico::X size=16.0 />
                </button>
                <span class="t-display studio-title">"Theme studio"</span>
                <span class="studio-sub">"Your app keeps its look until you use the theme"</span>
                <span class="spacer"></span>
                <span class="studio-side">
                    <Seg
                        options=opts(&[("edit", "Edit"), ("look", "Preview")])
                        value=Signal::derive(move || side.get())
                        on_change=Callback::new(move |v: String| side.set(v))
                    />
                </span>
                <button
                    class="icon-btn"
                    aria-label="Undo"
                    title="Undo"
                    disabled=move || s.past.with(Vec::is_empty)
                    on:click=move |_| s.undo()
                >
                    <Icon ico=Ico::RotateCcw size=15.0 />
                </button>
                <button class="icon-btn" aria-label="Copy as JSON" title="Copy as JSON" on:click=move |_| copy.run(())>
                    <Icon ico=Ico::Copy size=15.0 />
                </button>
                <Button
                    kind=ButtonKind::Primary
                    label=Signal::derive(move || if !checked.get() || good.get() { "Use this theme" } else { "Use it anyway" }.to_owned())
                    disabled=Signal::derive(move || !checked.get())
                    on_press=save
                />
            </header>
            <div class="studio-body">
                <div class="studio-edit">
                    <Assistant />
                    <Problems faint=faint broken=broken checked=checked />
                    <Basics />
                    <Colours />
                    <Shapes />
                    <Arrangement />
                </div>
                <Preview found=found />
            </div>
        </div>
    }
}

/// `first` when it is free, else the first free one of the iterator.
trait FirstFree: Iterator<Item = String> + Sized {
    fn fold_first_free(mut self, first: String, taken: impl Fn(&str) -> bool) -> String {
        if !taken(&first) {
            return first;
        }
        self.find(|id| !taken(id)).unwrap_or(first)
    }
}
impl<I: Iterator<Item = String>> FirstFree for I {}

// ----- preview --------------------------------------------------------------------------------

#[component]
fn Preview(found: RwSignal<Option<Vec<Found>>>) -> impl IntoView {
    let s = studio();
    let phone = crate::state::get().viewport.form_factor.get_untracked()
        == crate::theme::layout::FormFactor::Phone;
    let screen = RwSignal::new(if phone { "phone" } else { "desktop" }.to_owned());
    let frame = NodeRef::<html::Iframe>::new();
    let stage = NodeRef::<html::Div>::new();
    let size = Memo::new(move |_| {
        let id = screen.get();
        SCREENS
            .iter()
            .find(|x| x.0 == id)
            .map_or((1440.0, 900.0), |x| (x.2, x.3))
    });
    let scale = RwSignal::new(0.5f64);
    let fit = move || {
        let Some(el) = stage.try_get_untracked().flatten() else {
            return;
        };
        let (w, h) = size.get_untracked();
        let (sw, sh) = (f64::from(el.client_width()), f64::from(el.client_height()));
        if sw > 0.0 && sh > 0.0 {
            scale.set((sw / w).min(sh / h).min(1.0));
        }
    };
    let app = crate::state::get();
    Effect::new(move |_| {
        size.track();
        app.viewport.width.track();
        app.viewport.height.track();
        // After the change is laid out; twice covers the phone's Edit / Preview switch.
        request_animation_frame(fit);
        set_timeout(fit, Duration::from_millis(80));
    });
    // `found` is None until the frame says it runs.
    let show = move || {
        let theme = s.draft.get_untracked().bundle();
        let target = frame
            .try_get_untracked()
            .flatten()
            .and_then(|f| f.content_window());
        let origin = window().location().origin();
        if let (Some(w), Ok(origin), Ok(text)) =
            (target, origin, serde_json::to_string(&ShowTheme { theme }))
        {
            let _ = w.post_message(&text.into(), &origin);
        }
    };
    let turn = StoredValue::new(0u32);
    Effect::new(move |_| {
        s.draft.track();
        turn.update_value(|t| *t += 1);
        let now = turn.get_value();
        // A colour being dragged sends its last value, not every one on the way.
        set_timeout(
            move || {
                if turn.try_get_value() == Some(now) {
                    show();
                }
            },
            Duration::from_millis(90),
        );
    });
    let on_message =
        Closure::<dyn Fn(web_sys::MessageEvent)>::new(move |e: web_sys::MessageEvent| {
            let from = frame
                .try_get_untracked()
                .flatten()
                .and_then(|f| f.content_window());
            if from.is_none() || e.source().map(JsValue::from) != from.map(JsValue::from) {
                return;
            }
            let report = e
                .data()
                .as_string()
                .and_then(|t| serde_json::from_str::<Report>(&t).ok());
            if let Some(r) = report {
                // The first report has nothing in it: the page is up and wants a theme.
                if r.found.is_empty() {
                    show();
                }
                let _ = found.try_set(Some(r.found));
            }
        });
    let _ =
        window().add_event_listener_with_callback("message", on_message.as_ref().unchecked_ref());
    let on_message = StoredValue::new_local(on_message);
    on_cleanup(move || {
        on_message.with_value(|f| {
            let _ =
                window().remove_event_listener_with_callback("message", f.as_ref().unchecked_ref());
        });
    });
    // The findings are for the size they were made at.
    let resized = move |v: String| {
        screen.set(v);
        set_timeout(show, Duration::from_millis(200));
    };
    let src = window().location().pathname().map_or_else(
        |_| "/?preview=theme".to_owned(),
        |p| format!("{p}?preview=theme"),
    );
    let screens: Vec<(String, String)> = SCREENS
        .iter()
        .map(|x| (x.0.to_owned(), x.1.to_owned()))
        .collect();
    view! {
        <div class="studio-look">
            <div class="studio-look-head">
                <Seg
                    options=screens
                    value=Signal::derive(move || screen.get())
                    on_change=Callback::new(resized)
                />
                <span class="studio-sub">"Sample data. Click around to try it"</span>
            </div>
            <div class="studio-stage" node_ref=stage>
                <div
                    class="studio-screen"
                    style=move || {
                        let ((w, h), k) = (size.get(), scale.get());
                        format!("width:{}px;height:{}px", w * k, h * k)
                    }
                >
                    <iframe
                        node_ref=frame
                        title="Theme preview"
                        src=src
                        style=move || {
                            let ((w, h), k) = (size.get(), scale.get());
                            format!("width:{w}px;height:{h}px;transform:scale({k})")
                        }
                    ></iframe>
                    {move || found.with(Option::is_none).then(|| view! {
                        <div class="studio-wait"><span class="t-label m-shimmer-text">"Starting the preview…"</span></div>
                    })}
                </div>
            </div>
        </div>
    }
}

// ----- the assistant --------------------------------------------------------------------------

#[component]
fn Assistant() -> impl IntoView {
    let app = crate::state::get();
    let s = studio();
    let text = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let said = RwSignal::new(None::<Result<String, String>>);
    let turn = StoredValue::new(0u32);
    let providers = RwSignal::new(Vec::<SelectOption>::new());
    let provider = RwSignal::new(String::new());
    let online = Memo::new(move |_| app.conn.active_link().conn == crate::state::Conn::Online);
    Effect::new(move |_| {
        if !online.get() {
            return;
        }
        let Some(c) = app.conn.client() else { return };
        spawn_local(async move {
            let Ok(o) = crate::views::new_session::read_providers(&c).await else {
                return;
            };
            let options: Vec<SelectOption> = o
                .ready
                .iter()
                .map(|p| {
                    let label = p.label.clone();
                    let label = label
                        .unwrap_or_else(|| crate::state::sessions::provider_label(&p.provider));
                    SelectOption::new(p.provider.clone(), label)
                })
                .collect();
            // The one the user worked with last, else the first.
            let last = app
                .agents
                .list(app.hosts.active_id.get_untracked().as_deref());
            let last = last
                .iter()
                .map(|s| &s.agent.provider)
                .find(|p| options.iter().any(|o| o.value == **p));
            let pick = last
                .cloned()
                .or_else(|| options.first().map(|o| o.value.clone()));
            let _ = provider.try_set(pick.unwrap_or_default());
            let _ = providers.try_set(options);
        });
    });
    let folder = move || {
        app.selected_session()
            .map(|s| s.agent.cwd)
            .or_else(|| {
                let d = crate::state::projects::get();
                d.projects
                    .with(|p| p.first().map(|p| p.project_root_path.clone()))
            })
            .or_else(|| app.sessions().first().map(|s| s.agent.cwd.clone()))
    };
    let why_not = Memo::new(move |_| {
        if !online.get() {
            Some("Connect to a host to describe a theme. Everything below works without one.")
        } else if folder().is_none() {
            Some("Add a project on the host to describe a theme. Everything below works without one.")
        } else {
            None
        }
    });
    let ask = move || {
        let want = text.get_untracked().trim().to_owned();
        if want.is_empty() || busy.get_untracked() {
            return;
        }
        let (Some(c), Some(cwd)) = (app.conn.client(), untrack(folder)) else {
            return;
        };
        let who = ai::Asked {
            provider: provider.get_untracked(),
            cwd,
        };
        turn.update_value(|t| *t += 1);
        let now = turn.get_value();
        let live = move || turn.try_get_value() == Some(now);
        busy.set(true);
        said.set(None);
        let draft = s.draft.get_untracked();
        spawn_local(async move {
            let r = ai::ask(&c, &who, &want, &draft, live).await;
            if !live() {
                return;
            }
            busy.set(false);
            said.set(Some(r.map(|a| {
                let mut d = a.draft;
                let fixed = checks::repair(&mut d.theme);
                s.change(&format!("ask {now}"), |x| *x = d);
                text.set(String::new());
                if fixed.is_empty() {
                    a.note
                } else {
                    format!("{} Some colours were adjusted to stay readable.", a.note)
                }
            })));
        });
    };
    let stop = move || {
        turn.update_value(|t| *t += 1);
        busy.set(false);
    };
    view! {
        <section class="studio-card studio-ask">
            <h3 class="set-section-t">"Describe it"</h3>
            <textarea
                class="set-area"
                rows="3"
                aria-label="Describe the theme"
                placeholder="A calm forest at dusk, rounded cards, tools along the top…"
                disabled=move || busy.get() || why_not.get().is_some()
                prop:value=move || text.get()
                on:input=move |ev| text.set(event_target_value(&ev))
                on:keydown=move |ev| {
                    if ev.key() == "Enter" && (ev.ctrl_key() || ev.meta_key()) {
                        ev.prevent_default();
                        ask();
                    }
                }
            ></textarea>
            <div class="studio-ask-row">
                {move || {
                    let o = providers.get();
                    (o.len() > 1).then(|| view! {
                        <Select options=o chip=true value=Signal::derive(move || provider.get())
                            on_change=Callback::new(move |v: String| provider.set(v)) />
                    })
                }}
                <span class="spacer"></span>
                {move || busy.get().then(|| view! { <Button kind=ButtonKind::Ghost label="Stop" on_press=Callback::new(move |_| stop()) /> })}
                <Button
                    kind=ButtonKind::Primary
                    label=Signal::derive(move || if busy.get() { "Working on it" } else if s.past.with(Vec::is_empty) { "Create" } else { "Change" }.to_owned())
                    busy=busy
                    disabled=Signal::derive(move || {
                        why_not.get().is_some() || provider.with(String::is_empty) || text.with(|t| t.trim().is_empty())
                    })
                    on_press=Callback::new(move |_| ask())
                />
            </div>
            {move || why_not.get().map(|w| view! { <p class="studio-note">{w}</p> })}
            {move || said.get().map(|r| match r {
                Ok(t) => view! { <p class="studio-note" role="status">{t}</p> },
                Err(e) => view! { <p class="studio-note bad" role="alert">{e}</p> },
            }.into_any())}
        </section>
    }
}

// ----- what is wrong with it --------------------------------------------------------------------

#[component]
fn Problems(
    faint: Memo<Vec<checks::Faint>>,
    broken: Memo<Vec<String>>,
    checked: Memo<bool>,
) -> impl IntoView {
    let s = studio();
    let keys = move || {
        let mut k: Vec<&'static str> = faint.with(|f| f.iter().map(|f| f.fg).collect());
        k.dedup();
        k
    };
    view! {
        {move || {
            if !checked.get() {
                return ().into_any();
            }
            let (keys, broken) = (keys(), broken.get());
            if keys.is_empty() && broken.is_empty() {
                return view! {
                    <div class="studio-checks ok" role="status">
                        <Icon ico=Ico::Check size=14.0 />
                        <span>"Readable, and everything is in reach"</span>
                    </div>
                }
                .into_any();
            }
            let any = !keys.is_empty();
            view! {
                <div class="studio-checks" role="status">
                    <ul>
                        {any.then(|| view! {
                            <li>{format!("Hard to read: {}", keys.iter().map(|k| token_hint(k).to_lowercase()).collect::<Vec<_>>().join(", "))}</li>
                        })}
                        {broken.into_iter().map(|b| view! { <li>{b}</li> }).collect_view()}
                    </ul>
                    {any.then(|| view! {
                        <Button label="Fix colours" on_press=Callback::new(move |_| {
                            s.change("fix colours", |d| { checks::repair(&mut d.theme); });
                        }) />
                    })}
                </div>
            }
            .into_any()
        }}
    }
}

// ----- by hand ----------------------------------------------------------------------------------

#[component]
fn Line(#[prop(into)] label: String, children: Children) -> impl IntoView {
    view! {
        <div class="studio-line">
            <span class="studio-line-t">{label}</span>
            <span class="studio-line-c">{children()}</span>
        </div>
    }
}

fn options(all: &[(&str, &str)]) -> Vec<SelectOption> {
    all.iter().map(|(v, l)| SelectOption::new(*v, *l)).collect()
}

#[component]
fn Basics() -> impl IntoView {
    let s = studio();
    let bases = crate::state::get()
        .theme
        .list()
        .into_iter()
        .map(|t| SelectOption::new(t.id, t.label))
        .collect::<Vec<_>>();
    let base = move || {
        s.draft.with(|d| {
            d.theme
                .extends
                .clone()
                .unwrap_or_else(|| themes::base_of(&d.theme).id.to_owned())
        })
    };
    view! {
        <section class="studio-card">
            <h3 class="set-section-t">"Theme"</h3>
            <Line label="Name">
                <TextField
                    value=Signal::derive(move || s.draft.with(|d| d.theme.label.clone()))
                    width=190.0
                    on_change=Callback::new(move |v: String| {
                        if !v.is_empty() {
                            s.change("name", |d| d.theme.label = v.chars().take(60).collect());
                        }
                    })
                />
            </Line>
            <Line label="Start from">
                <Select
                    options=bases
                    value=Signal::derive(base)
                    on_change=Callback::new(move |v: String| s.change(&format!("start {v}"), |d| {
                        let (id, label) = (d.theme.id.clone(), d.theme.label.clone());
                        *d = Draft::from_theme(&v);
                        // Starting over keeps the name only if it is one the user gave.
                        if !label.starts_with("My ") {
                            d.theme.label = label;
                            d.theme.id = id;
                        }
                    }))
                />
            </Line>
            <Line label="Spacing">
                <Select
                    options=options(&[("compact", "Compact"), ("comfortable", "Comfortable"), ("airy", "Airy")])
                    value=Signal::derive(move || s.draft.with(|d| d.theme.density.clone().unwrap_or_else(|| "comfortable".into())))
                    on_change=Callback::new(move |v: String| s.change("density", |d| d.theme.density = Some(v)))
                />
            </Line>
        </section>
    }
}

#[component]
fn Colours() -> impl IntoView {
    let s = studio();
    let all = Memo::new(move |_| s.draft.with(|d| checks::palette(&d.theme)));
    view! {
        <section class="studio-card">
            <h3 class="set-section-t">"Colours"</h3>
            <div class="studio-colours">
                {OVERRIDABLE.iter().map(|k| {
                    let key: &'static str = k;
                    let value = Memo::new(move |_| all.with(|p| p.get(key).cloned().unwrap_or_default()));
                    view! {
                        <label class="studio-colour">
                            <input
                                type="color"
                                class="swatch"
                                prop:value=move || value.get()
                                on:input=move |ev| {
                                    let v = event_target_value(&ev);
                                    if is_hex(&v) {
                                        s.change(key, |d| {
                                            d.theme.colors.insert(key.to_owned(), v);
                                            themes::drop_derived(&mut d.theme.colors, key);
                                        });
                                    }
                                }
                            />
                            <span>{token_hint(key)}</span>
                        </label>
                    }
                }).collect_view()}
            </div>
        </section>
    }
}

/// Component variants worth a control here: (attribute, label, values).
type Variant = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);
const VARIANTS: &[Variant] = &[
    (
        "button",
        "Buttons",
        &[
            ("filled", "Filled"),
            ("tonal", "Tinted"),
            ("hairline", "Outlined"),
            ("ghost", "Plain"),
        ],
    ),
    (
        "card",
        "Cards",
        &[
            ("outlined", "Outlined"),
            ("raised", "Raised"),
            ("flat", "Flat"),
        ],
    ),
    (
        "tabs",
        "Tabs",
        &[
            ("pill", "Pill"),
            ("underline", "Underlined"),
            ("segmented", "Segmented"),
        ],
    ),
    (
        "row-hover",
        "Row hover",
        &[("bar", "Bar"), ("wash", "Tint"), ("none", "None")],
    ),
    (
        "msg-user",
        "Your messages",
        &[("bar", "Bar"), ("bubble", "Bubble"), ("plain", "Plain")],
    ),
    (
        "msg-assistant",
        "Replies",
        &[("unboxed", "On the page"), ("card", "Card")],
    ),
    (
        "prose",
        "Reply text",
        &[("sans", "Sans"), ("serif", "Serif")],
    ),
    (
        "tool-row",
        "Tool calls",
        &[
            ("boxed", "Boxed"),
            ("line", "Lines"),
            ("compact", "Compact"),
        ],
    ),
    (
        "session-list",
        "Session list",
        &[("clean", "Clean"), ("tech", "Tech")],
    ),
];

/// Radius steps and what they set: (value, label, corners, shape, card and menu px, control px).
const CORNERS: &[(&str, &str, &str, &str, u16, u16)] = &[
    ("cut", "Cut", "cut", "cut", 0, 0),
    ("square", "Square", "round", "round", 0, 0),
    ("soft", "Soft", "round", "round", 8, 6),
    ("round", "Round", "round", "round", 16, 10),
    ("pill", "Pill", "round", "pill", 18, 999),
];

fn corners_of(d: &Draft) -> &'static str {
    let tok = |k: &str| d.theme.tokens.get(k).map_or("", String::as_str);
    let px = |k: &str| tok(k).trim_end_matches("px").parse::<f64>().unwrap_or(0.0);
    if tok("corners") != "round" {
        return "cut";
    }
    match (px("r-button"), px("r-card")) {
        (b, _) if b >= 99.0 => "pill",
        (_, c) if c >= 12.0 => "round",
        (_, c) if c >= 2.0 => "soft",
        _ => "square",
    }
}

fn set_corners(d: &mut Draft, to: &str) {
    let Some((_, _, corners, shape, card, control)) = CORNERS.iter().find(|c| c.0 == to) else {
        return;
    };
    let t = &mut d.theme.tokens;
    t.insert("corners".into(), (*corners).into());
    for k in ["r-card", "r-menu", "r-cut"] {
        t.insert(k.into(), format!("{card}px"));
    }
    for k in ["r-button", "r-chip"] {
        t.insert(k.into(), format!("{control}px"));
    }
    // A full round on a tall field or row looks broken.
    for k in ["r-field", "r-row"] {
        t.insert(k.into(), format!("{}px", control.min(&12)));
    }
    d.theme.components.insert("shape".into(), (*shape).into());
}

#[component]
fn Shapes() -> impl IntoView {
    let s = studio();
    let variant = move |attr: &'static str| {
        move || {
            s.draft.with(|d| {
                let mut c = themes::base_of(&d.theme).look.components;
                for (k, v) in &d.theme.components {
                    c.set(k, v);
                }
                c.attrs()
                    .iter()
                    .find(|(k, _)| *k == attr)
                    .map_or("", |(_, v)| *v)
                    .to_owned()
            })
        }
    };
    let corners: Vec<SelectOption> = CORNERS
        .iter()
        .map(|c| SelectOption::new(c.0, c.1))
        .collect();
    view! {
        <section class="studio-card">
            <h3 class="set-section-t">"Shape"</h3>
            <Line label="Corners">
                <Select
                    options=corners
                    value=Signal::derive(move || s.draft.with(|d| corners_of(d).to_owned()))
                    on_change=Callback::new(move |v: String| s.change("corners", |d| set_corners(d, &v)))
                />
            </Line>
            {VARIANTS.iter().map(|(attr, label, values)| {
                let attr: &'static str = attr;
                view! {
                    <Line label=*label>
                        <Select
                            options=options(values)
                            value=Signal::derive(variant(attr))
                            on_change=Callback::new(move |v: String| s.change(attr, |d| {
                                d.theme.components.insert(attr.to_owned(), v);
                            }))
                        />
                    </Line>
                }
            }).collect_view()}
        </section>
    }
}

const PLACES: &[Variant] = &[
    (
        "nav",
        "Tools",
        &[
            ("rail", "Icon rail"),
            ("sidebar", "In the sidebar"),
            ("top", "Along the top"),
            ("dock", "Dock"),
            ("palette", "Menu"),
        ],
    ),
    (
        "sessions",
        "Session list",
        &[
            ("column", "Column"),
            ("overlay", "Drawer"),
            ("tabs", "Tabs"),
        ],
    ),
    ("side", "Side", &[("left", "Left"), ("right", "Right")]),
    (
        "header",
        "Title",
        &[
            ("bar", "Large"),
            ("breadcrumb", "One line"),
            ("centered", "Centred"),
        ],
    ),
    (
        "composer",
        "Message box",
        &[
            ("docked", "Docked"),
            ("floating", "Floating"),
            ("inline", "Inline"),
        ],
    ),
    (
        "surface",
        "Panes",
        &[("flush", "Joined"), ("islands", "Separate cards")],
    ),
];

const WIDTHS: &[(&str, &str, f64, f64)] = &[
    ("columnWidth", "List width", 220.0, 520.0),
    ("timelineWidth", "Conversation width", 560.0, 1600.0),
];

#[component]
fn Arrangement() -> impl IntoView {
    let s = studio();
    let now = Memo::new(move |_| s.draft.with(Draft::layout_values));
    let text = move |k: &'static str| {
        move || {
            now.with(|l| {
                l.values
                    .get(k)
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_owned()
            })
        }
    };
    let pane = move || {
        now.with(|l| {
            if l.values.get("aside").and_then(serde_json::Value::as_bool) != Some(true) {
                return "off".to_owned();
            }
            let place = l.values.get("asidePlace").and_then(|v| v.as_str());
            place.unwrap_or("right").to_owned()
        })
    };
    let layouts = {
        let mut v = vec![SelectOption::new("", "Your own")];
        v.extend(LAYOUTS.iter().map(|l| SelectOption::new(l.id, l.label)));
        v
    };
    view! {
        <section class="studio-card">
            <h3 class="set-section-t">"Layout"</h3>
            <Line label="Start from">
                <Select
                    options=layouts
                    value=Signal::derive(move || s.draft.with(|d| match d.layout {
                        Some(_) => String::new(),
                        None => d.builtin_layout().to_owned(),
                    }))
                    on_change=Callback::new(move |v: String| {
                        if !v.is_empty() {
                            s.change("layout", |d| d.use_layout(&v));
                        }
                    })
                />
            </Line>
            {PLACES.iter().map(|(key, label, values)| {
                let key: &'static str = key;
                view! {
                    <Line label=*label>
                        <Select
                            options=options(values)
                            value=Signal::derive(text(key))
                            on_change=Callback::new(move |v: String| s.change(key, |d| d.arrange(key, v.into())))
                        />
                    </Line>
                }
            }).collect_view()}
            <Line label="Changes and terminals">
                <Select
                    options=options(&[("off", "Hidden"), ("right", "Beside"), ("bottom", "Under")])
                    value=Signal::derive(pane)
                    on_change=Callback::new(move |v: String| s.change("aside", |d| {
                        d.arrange("aside", (v != "off").into());
                        // Its size is a width beside and a height under: take the place's own.
                        d.arrange("asideWidth", if v == "bottom" { 260 } else { 420 }.into());
                        if v != "off" {
                            d.arrange("asidePlace", v.into());
                        }
                    }))
                />
            </Line>
            {WIDTHS.iter().map(|(key, label, lo, hi)| {
                let (key, lo, hi): (&'static str, f64, f64) = (key, *lo, *hi);
                let value = move || now.with(|l| l.values.get(key).and_then(serde_json::Value::as_f64)).unwrap_or(0.0);
                view! {
                    <Line label=*label>
                        <input
                            type="range"
                            class="studio-range"
                            aria-label=*label
                            min=lo
                            max=hi
                            step="10"
                            // 0 fills the pane, which is as wide as it goes.
                            prop:value=move || if value() == 0.0 { hi } else { value() }.to_string()
                            on:input=move |ev| {
                                if let Ok(n) = event_target_value(&ev).parse::<f64>() {
                                    let fills = key == "timelineWidth" && n >= hi;
                                    s.change(key, |d| d.arrange(key, if fills { 0.0 } else { n }.into()));
                                }
                            }
                        />
                    </Line>
                }
            }).collect_view()}
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::themes::THEMES;

    #[test]
    fn a_draft_bundles_its_own_layout_first() {
        let mut d = Draft::from_theme("claude");
        assert_eq!(d.bundle().layouts[0], "sidebar");
        assert!(d.bundle().custom_layouts.is_empty());
        d.arrange("nav", "top".into());
        let b = d.bundle();
        assert_eq!(b.layouts[0], b.id);
        assert_eq!(b.custom_layouts[0].values["nav"], "top");
        assert_eq!(
            b.custom_layouts[0].values["composer"], "floating",
            "from Sidebar"
        );
        d.use_layout("dock");
        assert_eq!(d.bundle().layouts[0], "dock");
        assert!(d.layout.is_none());
    }

    #[test]
    fn corners_read_back_as_set() {
        let mut d = Draft::from_theme("graphite");
        for c in CORNERS {
            set_corners(&mut d, c.0);
            assert_eq!(corners_of(&d), c.0);
        }
    }

    #[test]
    fn every_control_sets_a_value_the_app_knows() {
        for (attr, _, values) in VARIANTS {
            for (v, _) in *values {
                assert!(
                    crate::theme::look::Components::BRACKET.set(attr, v),
                    "{attr} {v}"
                );
            }
        }
        for (key, _, values) in PLACES {
            for (v, _) in *values {
                let mut l = LayoutSpec::default();
                l.values.insert((*key).into(), (*v).into());
                let def = layouts::from_spec("x", &l, |_| "");
                assert_eq!(layouts::to_spec(&def).values[*key], *v, "{key}");
            }
        }
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("  Forest, at Dusk! "), "forest-at-dusk");
        assert_eq!(slug("森"), "");
        let free = (2..).map(|n| format!("a-{n}"));
        assert_eq!(
            free.fold_first_free("a".into(), |x| x == "a" || x == "a-2"),
            "a-3"
        );
    }

    #[test]
    fn every_builtin_theme_starts_a_readable_draft() {
        for t in THEMES {
            let d = Draft::from_theme(t.id);
            assert!(checks::contrast_of(&d.theme).is_empty(), "{}", t.id);
        }
    }
}
