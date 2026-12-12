//! Feedback Loop (port of the review page `page/index.html`): the side panel lists tickets;
//! the main pane is the page itself — header with the live dot, List | Board | Archive, filter
//! chips, the ticket modal, the render lightbox and the Chat ("Lead") drawer.

mod board;
mod lead;
mod lightbox;
mod thread;
mod ticket;

use leptos::prelude::*;

use crate::components::{Ico, Icon};
use crate::i18n::{t, t_with};
use crate::state::feedback_loop::{self as fl, store, Item, View, COLUMNS, STATUSES};
use crate::state::{self, Tool};
use crate::theme::layout::FormFactor;

thread_local! {
    static ASK: std::cell::Cell<Option<RwSignal<Option<super::util::Ask>>>> = const { std::cell::Cell::new(None) };
}

fn ask_slot() -> RwSignal<Option<super::util::Ask>> {
    if let Some(s) = ASK.with(|a| a.get()) {
        return s;
    }
    // App-lifetime slot: the root owner must be forgotten, or dropping it disposes the signal.
    let owner = state::app_root();
    let s = owner.with(|| RwSignal::new(None));
    std::mem::forget(owner);
    ASK.with(|a| a.set(Some(s)));
    s
}

/// Opens the page's confirm dialog (`flConfirm`).
pub fn ask(a: super::util::Ask) {
    ask_slot().set(Some(a));
}

/// Loads once the host is online and runs the plugin; ticks timers; follows `?fl=`.
fn use_loader() {
    let f = store();
    fl::install_router();
    Effect::new(move |_| {
        if state::checkout::online() && fl::supported() && !f.loaded.get_untracked() {
            f.load();
        }
    });
    // A `?fl=<id>` launch opens its ticket once the items arrive.
    Effect::new(move |done: Option<bool>| {
        if done == Some(true) {
            return true;
        }
        if !f.loaded.get() {
            return false;
        }
        if let Some(id) = fl::deep_link() {
            f.open_ticket(&id);
        }
        true
    });
    let h = set_interval_with_handle(
        move || f.tick.update(|n| *n += 1),
        std::time::Duration::from_secs(1),
    );
    on_cleanup(move || {
        if let Ok(h) = h {
            h.clear();
        }
    });
}

/// Status pill: `s-<status>` tints it.
#[component]
pub fn Pill(
    #[prop(into)] status: String,
    #[prop(optional, into)] label: Option<String>,
) -> impl IntoView {
    let label = label.unwrap_or_else(|| t(fl::status_key(&status)).to_owned());
    view! { <span class=format!("fl-pill s-{status}")>{label}</span> }
}

/// Avatar initial with a stable tint (`--fl-av-N`).
#[component]
pub fn Avatar(#[prop(into)] name: String, #[prop(optional)] class: &'static str) -> impl IntoView {
    let hue = fl::avatar_hue(&name);
    let ch: String = name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".into());
    view! { <span class=format!("fl-av fl-av-{hue} {class}") title=name>{ch}</span> }
}

#[component]
pub fn Avatars(names: Vec<String>) -> impl IntoView {
    (!names.is_empty()).then(|| {
        view! {
            <span class="fl-avs">
                {names.into_iter().take(3).map(|n| view! { <Avatar name=n /> }).collect_view()}
            </span>
        }
    })
}

/// "4m ago", refreshed by the store's tick.
#[component]
pub fn Ago(#[prop(into)] at: String, #[prop(optional, into)] prefix: String) -> impl IntoView {
    let f = store();
    let title = at.clone();
    view! {
        <span class="fl-ago" title=title>
            {move || {
                f.tick.get();
                if at.is_empty() { String::new() } else { format!("{prefix}{}", fl::ago(&at)) }
            }}
        </span>
    }
}

/// An image from the site dir or a direct URL; blank until loaded.
#[component]
pub fn Img(#[prop(into)] src: String, #[prop(optional, into)] alt: String) -> impl IntoView {
    let f = store();
    move || {
        f.image(&src)
            .map(|u| view! { <img src=u alt=alt.clone() loading="lazy" decoding="async" draggable="false" /> })
    }
}

/// "Name · Working · 4m 09s" or "Starting agent…" while an agent works an item.
#[component]
pub fn Working(#[prop(into)] item: String) -> impl IntoView {
    let f = store();
    move || {
        f.tick.get();
        if f.active_agent(&item).is_some() {
            let name = f.agent_name(&item).unwrap_or_default();
            let short = if name.chars().count() > 28 {
                format!("{}…", name.chars().take(27).collect::<String>())
            } else {
                name.clone()
            };
            let dur = f
                .run_start(&item)
                .and_then(|s| fl::parse_ms(&s))
                .map(|s| format!(" · {}", fl::work_dur(((fl::now_ms() - s) / 1000.0) as i64)))
                .unwrap_or_default();
            let pre = if short.is_empty() {
                String::new()
            } else {
                format!("{short} · ")
            };
            Some(
                view! {
                    <span class="fl-wk" title=name>{format!("{pre}{}{dur}", t("fl.working"))}</span>
                }
                .into_any(),
            )
        } else if f.starting(&item) {
            Some(view! { <span class="fl-wk fl-wk-start"><span class="fl-spin"></span>{t("fl.starting_agent")}</span> }.into_any())
        } else {
            None
        }
    }
}

/// The side panel: a compact ticket list (search + rows by column) that opens tickets in the
/// main pane. On phones the panel is the whole page.
#[component]
pub fn FlPanel() -> impl IntoView {
    use_loader();
    let app = state::get();
    let f = store();
    let phone = move || app.viewport.form_factor.get() == FormFactor::Phone;
    move || {
        if phone() {
            return view! { <FlMain /> }.into_any();
        }
        view! {
            <div class="panel pn fl-side">
                <crate::shell::panel_head::PanelHead title=Signal::derive(|| t("tool.feedback_loop").to_owned())>
                    <button class="icon-btn" aria-label=move || t("fl.refresh") on:click=move |_| f.load()>
                        <Icon ico=Ico::RefreshCw size=14.0 class="faint" />
                    </button>
                </crate::shell::panel_head::PanelHead>
                <Gate>
                    <div class="pn-search fl-side-search">
                        <Icon ico=Ico::Search size=13.0 class="faint" />
                        <input
                            class="fl-input"
                            type="search"
                            placeholder=move || t("fl.filter_placeholder")
                            prop:value=move || f.query.get()
                            on:input=move |e| f.query.set(event_target_value(&e))
                        />
                    </div>
                    <div class="fl-side-list">
                        {move || {
                            let cols = f.columns();
                            COLUMNS
                                .iter()
                                .zip(cols)
                                .filter(|(_, l)| !l.is_empty())
                                .map(|(c, l)| {
                                    let n = l.len();
                                    view! {
                                        <div class="fl-side-group">
                                            <div class="group-head">
                                                <span class=format!("fl-pill {}", c.pill)>{t(c.key)}</span>
                                                <span class="t-mono group-count">{n}</span>
                                            </div>
                                            {l.into_iter().map(|it| view! { <SideRow item=it /> }).collect_view()}
                                        </div>
                                    }
                                })
                                .collect_view()
                        }}
                    </div>
                </Gate>
            </div>
        }
        .into_any()
    }
}

#[component]
fn SideRow(item: Item) -> impl IntoView {
    let f = store();
    let id = item.id.clone();
    let id2 = id.clone();
    let on = move || f.open.get().as_deref() == Some(id2.as_str());
    let working = f.active_agent(&item.id).is_some();
    view! {
        <button class="fl-side-row" class:on=on on:click=move |_| f.open_ticket(&id)>
            <span class="fl-num">{format!("#{}", item.id)}</span>
            <span class="fl-side-title">{item.title.clone()}</span>
            {working.then(|| view! { <span class="fl-adot" title="Agent working"></span> })}
            <Avatars names=item.assignees.clone() />
        </button>
    }
}

/// Shows its children when the host runs the plugin, else why not.
#[component]
fn Gate(children: ChildrenFn) -> impl IntoView {
    let f = store();
    move || {
        if !state::checkout::online() {
            view! { <div class="pn-empty pn-muted">{t("fl.offline")}</div> }.into_any()
        } else if !fl::supported() {
            view! { <div class="pn-empty pn-muted">{t("fl.unsupported")}</div> }.into_any()
        } else if !f.loaded.get() {
            view! { <div class="pn-empty pn-muted">{t("fl.loading")}</div> }.into_any()
        } else if let Some(e) = f.error.get() {
            view! { <div class="pn-error t-mono">{e}</div> }.into_any()
        } else {
            children().into_any()
        }
    }
}

/// The page: header, view tabs, filters, content and overlays.
#[component]
pub fn FlMain() -> impl IntoView {
    use_loader();
    let f = store();
    let app = state::get();
    // Escape closes the top overlay (lightbox handles its own keys).
    let keys = window_event_listener(leptos::ev::keydown, move |e| {
        if e.key() != "Escape" || f.lightbox.get_untracked().is_some() {
            return;
        }
        if app.ui.tool.get_untracked() != Tool::FeedbackLoop {
            return;
        }
        if f.cancel_ask.get_untracked().is_some() {
            f.cancel_ask.set(None);
        } else if f.open.get_untracked().is_some() || f.open_archived.get_untracked().is_some() {
            f.close_ticket();
        } else if f.lead_open.get_untracked() {
            f.set_lead(false);
        }
    });
    on_cleanup(move || keys.remove());
    view! {
        <div class="detail fl-page" class:fl-modal-open=move || f.open.get().is_some() || f.open_archived.get().is_some()>
            <Header />
            <Gate>
                <div class="fl-body">
                    {move || match f.view.get() {
                        View::List => view! { <ListView /> }.into_any(),
                        View::Board => view! { <board::Board /> }.into_any(),
                        View::Archive => view! { <ticket::ArchiveView /> }.into_any(),
                    }}
                </div>
                <ticket::TicketModal />
                <ticket::ArchivedModal />
                <lightbox::Lightbox />
                <lead::Lead />
                <CancelConfirm />
                <ticket::AssignPop />
                <super::util::Confirm ask=ask_slot() />
                <Toast />
            </Gate>
        </div>
    }
}

#[component]
fn Header() -> impl IntoView {
    let f = store();
    let stale = move || {
        f.tick.get();
        let last = f.last_sync.get();
        !f.live.get() && last > 0.0 && fl::now_ms() - last > 17_000.0
    };
    view! {
        <header class="fl-head">
            <div class="fl-top">
                <div class="fl-brand">
                    <span class="fl-logomark"><Icon ico=Ico::MessageSquare size=20.0 /></span>
                    <div class="fl-bt">
                        <span class="fl-kicker">{move || t("fl.brand")}</span>
                        <h1 class="fl-h1">{move || {
                            let a = f.app_name.get();
                            if a.is_empty() { t("fl.review").to_owned() } else { a }
                        }}</h1>
                        {move || {
                            let s = f.subtitle.get();
                            (!s.is_empty()).then(|| view! { <span class="fl-subt">{s}</span> })
                        }}
                    </div>
                </div>
                <div class="fl-vtabs" role="tablist" aria-label="View">
                    {[View::List, View::Board, View::Archive]
                        .into_iter()
                        .map(|v| {
                            let key = match v {
                                View::List => "fl.view.list",
                                View::Board => "fl.view.board",
                                View::Archive => "fl.view.archive",
                            };
                            view! {
                                <button
                                    type="button"
                                    role="tab"
                                    class:sel=move || f.view.get() == v
                                    aria-selected=move || (f.view.get() == v).to_string()
                                    on:click=move |_| f.set_view(v)
                                >
                                    {move || t(key)}
                                </button>
                            }
                        })
                        .collect_view()}
                </div>
                <span class="fl-live" class:stale=stale>
                    <i></i>
                    <span>{move || {
                        f.tick.get();
                        if f.live.get() {
                            t("fl.live").to_owned()
                        } else if f.last_sync.get() > 0.0 {
                            if stale() {
                                t_with("fl.offline_since", &[("ago", &fl::ago_ms(fl::now_ms() - f.last_sync.get()))])
                            } else {
                                t("fl.live_polling").to_owned()
                            }
                        } else {
                            t("fl.loading").to_owned()
                        }
                    }}</span>
                </span>
            </div>
            <Show when=move || f.view.get() != View::Archive>
                <Show when=move || f.view.get() == View::List>
                    <Chips />
                </Show>
                <div class="fl-tools">
                    <input
                        class="fl-input fl-search"
                        type="search"
                        placeholder=move || t("fl.filter_placeholder")
                        prop:value=move || f.query.get()
                        on:input=move |e| f.query.set(event_target_value(&e))
                    />
                    <select
                        class="fl-input fl-projsel"
                        aria-label="Project"
                        on:change=move |e| f.set_project(event_target_value(&e))
                        prop:value=move || f.project.get()
                    >
                        <option value="">{move || t("fl.all_projects")}</option>
                        {move || f.projects().into_iter().map(|p| {
                            let sel = f.project.get_untracked() == p;
                            view! { <option value=p.clone() selected=sel>{p.clone()}</option> }
                        }).collect_view()}
                    </select>
                    <Show when=move || f.view.get() == View::List>
                        <label class="fl-incd">
                            <input
                                type="checkbox"
                                prop:checked=move || f.include_done.get()
                                on:change=move |e| f.set_include_done(event_target_checked(&e))
                            />
                            {move || t("fl.include_done")}
                        </label>
                        <ExpandAll />
                    </Show>
                </div>
            </Show>
        </header>
    }
}

#[component]
fn ExpandAll() -> impl IntoView {
    let f = store();
    let all_open = move || {
        let v = f.list_items();
        !v.is_empty() && v.iter().all(|it| f.is_open(it))
    };
    view! {
        <button class="fl-btn fl-ghost" on:click=move |_| {
            let open = !all_open();
            for it in f.list_items() {
                f.toggle_open(&it.id, open);
            }
        }>
            {move || if all_open() { t("fl.collapse_all") } else { t("fl.expand_all") }}
        </button>
    }
}

#[component]
fn Chips() -> impl IntoView {
    let f = store();
    view! {
        <div class="fl-bar" role="toolbar">
            {move || {
                let (c, n, gh) = f.counts();
                let sel = f.filter.get();
                let all = if f.include_done.get() { n } else { n - c.get("done").copied().unwrap_or(0) };
                let mut out = vec![view! {
                    <button class="fl-chip" class:sel=sel.is_none() on:click=move |_| f.set_filter(None)>
                        <b>{all}</b>{t("fl.all")}
                    </button>
                }
                .into_any()];
                for s in STATUSES {
                    let k = c.get(s).copied().unwrap_or(0);
                    let on = sel.as_deref() == Some(s);
                    out.push(view! {
                        <button
                            class=format!("fl-chip s-{s}")
                            class:sel=on
                            class:zero=k == 0
                            data-f=s
                            on:click=move |_| f.set_filter(Some(s.to_owned()))
                        >
                            <span class="fl-dot"></span><b>{k}</b>{t(fl::status_key(s))}
                        </button>
                    }
                    .into_any());
                }
                out.push(view! {
                    <button
                        class="fl-chip fl-ghc"
                        class:sel=sel.as_deref() == Some("gh")
                        class:zero=gh == 0
                        data-f="gh"
                        on:click=move |_| f.set_filter(Some("gh".into()))
                    >
                        <b>{gh}</b>{t("fl.new_from_github")}
                    </button>
                }
                .into_any());
                out
            }}
        </div>
    }
}

#[component]
fn ListView() -> impl IntoView {
    let f = store();
    move || {
        let items = f.list_items();
        if items.is_empty() {
            let any = f.items.with(|l| !l.is_empty());
            return view! {
                <p class="fl-none">{if any { t("fl.nothing_matches") } else { t("fl.no_items") }}</p>
            }
            .into_any();
        }
        view! {
            <main class="fl-list">
                <For
                    each=move || f.list_items()
                    key=|it| it.id.clone()
                    children=move |it| view! { <ticket::ItemCard id=it.id /> }
                />
            </main>
        }
        .into_any()
    }
}

/// "Keep working" / "Cancel task and move" when a move would leave In progress mid-run.
#[component]
fn CancelConfirm() -> impl IntoView {
    let f = store();
    move || {
        f.cancel_ask.get().map(|a| {
            let col = COLUMNS[fl::column_of(&a.to)].key;
            let msg = t_with(
                "fl.cancel_body",
                &[("id", &a.id), ("col", t(col))],
            );
            let a2 = a.clone();
            view! {
                <div class="fl-confirm" role="alertdialog" aria-modal="true" on:click=move |_| f.cancel_ask.set(None)>
                    <div class="fl-cbox" on:click=|e| e.stop_propagation()>
                        <p class="fl-cm">{msg}</p>
                        <div class="fl-cb">
                            <button class="fl-btn fl-secondary" on:click=move |_| f.cancel_ask.set(None)>{t("fl.keep_working")}</button>
                            <button class="fl-btn fl-danger" autofocus on:click=move |_| {
                                f.cancel_ask.set(None);
                                f.move_item(a2.id.clone(), Some(a2.to.clone()), a2.order, true);
                            }>{t("fl.cancel_and_move")}</button>
                        </div>
                    </div>
                </div>
            }
        })
    }
}

/// Error toast (`flToast`): coral border, 5 s; success toasts are neutral and shorter.
#[component]
fn Toast() -> impl IntoView {
    let f = store();
    Effect::new(move |_| {
        if let Some((_, ok)) = f.toast.get() {
            let ms = if ok { 2200 } else { 5000 };
            set_timeout(
                move || f.toast.set(None),
                std::time::Duration::from_millis(ms),
            );
        }
    });
    move || {
        f.toast.get().map(|(text, ok)| {
            view! { <div class="fl-toast" class:ok=ok role="alert">{text}</div> }
        })
    }
}

/// A ticket's link (`?fl=<id>` on this app's address).
pub fn ticket_url(id: &str) -> String {
    web_sys::window()
        .and_then(|w| w.location().href().ok())
        .map(|h| {
            let base = h.split(['?', '#']).next().unwrap_or_default().to_owned();
            format!("{base}?fl={id}")
        })
        .unwrap_or_default()
}

/// Copies a ticket link; `done(true)` when it landed on the clipboard.
pub fn copy_link(id: &str, done: impl FnOnce(bool) + 'static) {
    let url = ticket_url(id);
    leptos::task::spawn_local(async move {
        let ok = crate::native::clipboard_write(&url).await.is_ok();
        if !ok {
            store().toast(format!("Could not copy. The link is {url}"), false);
        }
        done(ok);
    });
}
