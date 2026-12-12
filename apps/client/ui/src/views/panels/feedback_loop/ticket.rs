//! A ticket: the List card (head, content, chat), the same card as the Board's modal with
//! Previous/Next and the status menu, the Archive grid and its modal, and the Assign popover.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use super::thread::{Md, Thread};
use super::{copy_link, Ago, Avatar, Avatars, Img, Pill, Working};
use crate::components::{Ico, Icon};
use crate::i18n::{t, t_with};
use crate::state::feedback_loop::{store, Item, LbTab, COLUMNS};
use crate::state::{self, Tool};

/// Opens an agent's session in this app.
pub fn open_agent(id: &str) {
    let ui = state::get().ui;
    ui.set_tool(Tool::Sessions);
    ui.open_chat(id.to_owned());
}

fn rect_of(e: &web_sys::MouseEvent) -> (f64, f64) {
    e.current_target()
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        .map(|el| {
            let r = el.get_bounding_client_rect();
            (r.left(), r.bottom() + 6.0)
        })
        .unwrap_or((e.client_x() as f64, e.client_y() as f64))
}

/// Assign · Copy link · GitHub · Approve / Mark done / Archive.
#[component]
fn HeadTools(item: Item) -> impl IntoView {
    let f = store();
    let id = item.id.clone();
    let copied = RwSignal::new(false);
    let gh = item.github_url(&f.gh_repo());
    let as_ = item.assignees.clone();
    let asg_title = if as_.is_empty() {
        t("fl.assign_someone").to_owned()
    } else {
        format!("Assigned to {} · change", as_.join(", "))
    };
    let asg_label = match as_.len() {
        0 => format!("+ {}", t("fl.assign")),
        1 => as_[0].clone(),
        n => format!("{} +{}", as_[0], n - 1),
    };
    let done_like = item.status == "done" || item.status == "no-ui";
    let review = f.in_review(&item);
    let (i1, i2, i3, i4) = (id.clone(), id.clone(), id.clone(), id.clone());
    view! {
        <span class="fl-htools" on:click=|e| e.stop_propagation()>
            <button class="fl-hbtn fl-hasg" class:none=as_.is_empty() title=asg_title on:click=move |e| {
                let (x, y) = rect_of(&e);
                f.assign.set(Some((i1.clone(), x, y)));
            }>
                <Avatars names=as_.clone() />{asg_label}
            </button>
            <button class="fl-hbtn" class:ok=move || copied.get() title=move || t("fl.copy_link_title") on:click=move |_| {
                copy_link(&i2, move |ok| {
                    if ok {
                        copied.set(true);
                        set_timeout(move || copied.set(false), std::time::Duration::from_millis(1600));
                    }
                });
            }>
                {move || if copied.get() { t("fl.copied") } else { t("fl.copy_link") }}
            </button>
            {gh.map(|u| view! {
                <button class="fl-hbtn" title=format!("Open issue #{id} on GitHub") on:click=move |_| crate::native::open_external(&u)>
                    "GitHub ↗"
                </button>
            })}
            {if done_like {
                view! {
                    <button class="fl-hbtn" title=move || t("fl.archive_title") on:click=move |_| f.archive_item(&i3)>{move || t("fl.archive")}</button>
                }.into_any()
            } else if review {
                view! {
                    <button class="fl-hbtn fl-success" title=move || t("fl.approve_title") on:click=move |_| f.approve(&i4)>{move || format!("✓ {}", t("fl.approve"))}</button>
                }.into_any()
            } else {
                let busy = RwSignal::new(false);
                view! {
                    <button class="fl-hbtn fl-mdone" title=move || t("fl.mark_done") on:click=move |_| { busy.set(true); f.mark_done(&i4); }>
                        {move || if busy.get() { "…".to_owned() } else { t("fl.mark_done").to_owned() }}
                    </button>
                }.into_any()
            }}
        </span>
    }
}

/// The card head: number, title, tools, then the meta row.
#[component]
fn Head(item: Item) -> impl IntoView {
    let f = store();
    let (open_fb, all_fb) = f.feedback_counts(&item.id);
    let agent = f.active_agent(&item.id);
    let n = item.renders.len();
    view! {
        <span class="fl-num" title=format!("#{}", item.reference())>{format!("#{}", item.id)}</span>
        <span class="fl-title">{item.title.clone()}</span>
        <HeadTools item=item.clone() />
        <span class="fl-meta">
            <Working item=item.id.clone() />
            <Pill status=item.status.clone() />
            {item.github_closed().then(|| view! { <Pill status="closed" /> })}
            {(item.source.as_deref() == Some("github")).then(|| view! { <span class="fl-newgh">{t("fl.new_from_github_lc")}</span> })}
            {agent.map(|a| {
                let short: String = a.chars().take(8).collect();
                view! {
                    <button class="fl-hlink" title=move || t("fl.open_in_frogg") on:click=move |e| { e.stop_propagation(); open_agent(&a) }>
                        {format!("agent {short} ↗")}
                    </button>
                }
            })}
            <span class="fl-ptag" title=format!("Project · refs as #{}", item.reference())>
                {if item.code().is_empty() { item.project() } else { format!("{} · {}", item.code(), item.project()) }}
            </span>
            {item.area_text().map(|a| view! { <span>{a}</span> })}
            {(n > 0).then(|| view! { <span>{format!("{n} view{}", if n > 1 { "s" } else { "" })}</span> })}
            {(all_fb > 0).then(|| view! {
                <span class:fl-fbcount={open_fb > 0}>
                    {if open_fb > 0 { format!("{open_fb} open feedback") } else { format!("{all_fb} feedback") }}
                </span>
            })}
            {item.updated_at.clone().map(|u| view! { <Ago at=u prefix="updated " /> })}
        </span>
    }
}

/// Failed / blocked / cancelled callout, dismissible per note text.
#[component]
fn StatusNote(item: Item) -> impl IntoView {
    let f = store();
    let note = item.status_note.clone().unwrap_or_default();
    let kind = if item.status == "failed" || item.status == "blocked" {
        item.status.clone()
    } else if note.to_lowercase().contains("cancelled") || note.to_lowercase().contains("canceled")
    {
        "cancelled".into()
    } else {
        String::new()
    };
    let id = item.id.clone();
    let n2 = note.clone();
    move || {
        let hidden = note.is_empty()
            || kind.is_empty()
            || f.note_dismissed.with(|m| m.get(&id) == Some(&note));
        (!hidden).then(|| {
            let cls = if kind == "blocked" { "s-blocked" } else { "s-failed" };
            let label = match kind.as_str() {
                "failed" => t("fl.st.failed"),
                "blocked" => t("fl.st.blocked"),
                _ => t("fl.cancelled"),
            };
            let (id, n3) = (id.clone(), n2.clone());
            view! {
                <div class=format!("fl-statusnote {cls}") role="status">
                    <b>{label}</b><span>{n2.clone()}</span>
                    <button type="button" title="Dismiss" aria-label="Dismiss" on:click=move |_| f.dismiss_note(&id, &n3)>"×"</button>
                </div>
            }
        })
    }
}

/// One side of a render pair.
#[component]
fn Shot(item: Item, ri: usize, after: bool) -> impl IntoView {
    let f = store();
    let r = item.renders[ri].clone();
    let file = if after {
        r.after.clone()
    } else {
        r.before.clone()
    };
    let sub = if after {
        r.after_caption.clone()
    } else {
        r.before_caption.clone()
    };
    let cur = r.before_label.clone().or_else(|| {
        (item.source.as_deref() == Some("github") && r.after.is_none()).then(|| "Current".into())
    });
    let label = if after {
        "AFTER".to_owned()
    } else {
        cur.clone()
            .unwrap_or_else(|| "BEFORE".into())
            .to_uppercase()
    };
    let cls = if after { "fl-shot after" } else { "fl-shot" };
    match file {
        None => {
            let txt = if after {
                if cur.is_some() {
                    "No after yet"
                } else {
                    "No after"
                }
            } else {
                "No before"
            };
            view! { <div class=format!("{cls} na")>{txt}</div> }.into_any()
        }
        Some(src) => {
            let id = item.id.clone();
            let tab = if after { LbTab::After } else { LbTab::Before };
            view! {
                <button class=cls aria-label=format!("{label}: {}", r.caption.clone().unwrap_or_else(|| item.title.clone()))
                    on:click=move |_| f.open_render(&id, ri, tab)>
                    <Img src=src />
                    <span class="fl-tag">{label.clone()}</span>
                    {sub.map(|s| view! { <span class="fl-sub">{s}</span> })}
                </button>
            }
            .into_any()
        }
    }
}

/// Status note, description, attachments and renders.
#[component]
pub fn Content(item: Item) -> impl IntoView {
    let f = store();
    let id = item.id.clone();
    let atts = item.attachments.clone();
    view! {
        <div class="fl-content">
            <StatusNote item=item.clone() />
            {item.text().map(|tx| view! { <div class="fl-notes"><Md text=tx /></div> })}
            {(!atts.is_empty()).then(|| view! {
                <div class="fl-attstrip">
                    <span class="fl-al">{t("fl.attachments")}" "<span>{t("fl.from_page_chat")}</span></span>
                    <super::thread::Atts item=id.clone() atts=atts.clone() />
                </div>
            })}
            {if item.renders.is_empty() {
                let msg = match item.status.as_str() {
                    "no-ui" => t("fl.no_ui_change"),
                    "done" => t("fl.no_renders_attached"),
                    _ => t("fl.no_renders_yet"),
                };
                view! { <p class="fl-empty">{msg}</p> }.into_any()
            } else {
                view! {
                    <div class="fl-renders">
                        {item.renders.iter().enumerate().map(|(ri, r)| {
                            let id = item.id.clone();
                            let any = r.before.is_some() || r.after.is_some();
                            view! {
                                <div class="fl-render">
                                    <div class="fl-caprow">
                                        {r.caption.clone().map(|c| view! { <p class="fl-cap">{c}</p> })}
                                        <span class="sp"></span>
                                        {any.then(|| view! {
                                            <button class="fl-cmp" on:click=move |_| f.open_render(&id, ri, LbTab::Compare)>{t("fl.compare")}</button>
                                        })}
                                    </div>
                                    <div class="fl-pair">
                                        <Shot item=item.clone() ri=ri after=false />
                                        <Shot item=item.clone() ri=ri after=true />
                                    </div>
                                </div>
                            }
                        }).collect_view()}
                    </div>
                }.into_any()
            }}
        </div>
    }
}

/// A List card: collapsible, flashes when it changes live.
#[component]
pub fn ItemCard(id: String) -> impl IntoView {
    let f = store();
    let item = {
        let id = id.clone();
        Memo::new(move |_| f.items.with(|l| l.iter().find(|i| i.id == id).cloned()))
    };
    let open = move || item.get().is_some_and(|it| f.is_open(&it));
    let flash_gen = {
        let id = id.clone();
        Memo::new(move |_| f.flash.with(|m| m.get(&id).copied().unwrap_or(0)))
    };
    let el = NodeRef::<leptos::html::Section>::new();
    // Restart the flash animation on each live change.
    Effect::new(move |prev: Option<u64>| {
        let g = flash_gen.get();
        if prev.is_some_and(|p| p != g) {
            if let Some(e) = el.get() {
                let cl = e.class_list();
                let _ = cl.remove_1("flash");
                let _ = e.offset_width();
                let _ = cl.add_1("flash");
            }
        }
        g
    });
    let id2 = id.clone();
    view! {
        <section node_ref=el class=move || format!("fl-item s-{}", item.get().map(|i| i.status).unwrap_or_default()) class:open=open
            class:fl-working=move || f.active_agent(&id2).is_some()>
            {move || item.get().map(|it| {
                let id = it.id.clone();
                view! {
                    <div class="fl-ihead" role="button" tabindex="0" aria-expanded=move || open().to_string()
                        on:click={let id = id.clone(); move |_| { let o = !open(); f.toggle_open(&id, o); }}
                        on:keydown={let id = id.clone(); move |e: web_sys::KeyboardEvent| {
                            if e.key() == "Enter" || e.key() == " " {
                                if e.target().and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok()).is_some_and(|t| t.class_list().contains("fl-ihead")) {
                                    e.prevent_default();
                                    let o = !open();
                                    f.toggle_open(&id, o);
                                }
                            }
                        }}
                    >
                        <Head item=it.clone() />
                        <span class="fl-chev"><Icon ico=Ico::ChevronRight size=16.0 /></span>
                    </div>
                }
            })}
            <Show when=open>
                {move || item.get().map(|it| view! {
                    <div class="fl-ibody">
                        <Content item=it.clone() />
                        <Thread item=it.id.clone() />
                    </div>
                })}
            </Show>
        </section>
    }
}

/// The Board's ticket modal (`bmIn`): status menu, position, Previous/Next, close.
#[component]
pub fn TicketModal() -> impl IntoView {
    let f = store();
    let item = Memo::new(move |_| {
        let id = f.open.get()?;
        f.items.with(|l| l.iter().find(|i| i.id == id).cloned())
    });
    // Arrow keys step tickets while no field has focus.
    let keys = window_event_listener(leptos::ev::keydown, move |e| {
        if f.open.get_untracked().is_none() || f.lightbox.get_untracked().is_some() {
            return;
        }
        if e.alt_key() || e.ctrl_key() || e.meta_key() {
            return;
        }
        let typing = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .is_some_and(|t| {
                t.closest("input,textarea,select,[contenteditable]")
                    .ok()
                    .flatten()
                    .is_some()
            });
        if typing || f.status_menu.get_untracked().is_some() || f.assign.get_untracked().is_some() {
            return;
        }
        match e.key().as_str() {
            "ArrowUp" | "ArrowLeft" => {
                e.prevent_default();
                f.step_ticket(-1);
            }
            "ArrowDown" | "ArrowRight" => {
                e.prevent_default();
                f.step_ticket(1);
            }
            _ => {}
        }
    });
    on_cleanup(move || keys.remove());
    move || {
        item.get().map(|it| {
            let order = f.board_order();
            let k = order.iter().position(|x| *x == it.id).map(|k| k + 1).unwrap_or(0);
            let ci = f.column(&it);
            let col = &COLUMNS[ci];
            let id = it.id.clone();
            view! {
                <div class="fl-bmback" on:click=move |_| f.close_ticket()></div>
                <section class=format!("fl-item fl-modal open s-{}", it.status) role="dialog" aria-modal="true" aria-label=it.title.clone()>
                    <div class="fl-bmbar">
                        <div class="fl-bmstl">
                            <button class="fl-bmst" aria-haspopup="listbox"
                                aria-expanded=move || f.status_menu.get().is_some().to_string()
                                on:click={let id = id.clone(); move |e| {
                                    if f.status_menu.get_untracked().is_some() { f.status_menu.set(None); return; }
                                    let (x, y) = rect_of(&e);
                                    f.status_menu.set(Some((id.clone(), x, y)));
                                }}
                                on:keydown={let id = id.clone(); move |e: web_sys::KeyboardEvent| {
                                    if e.key() == "ArrowDown" || e.key() == "ArrowUp" {
                                        e.prevent_default();
                                        let r = e.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()).map(|el| el.get_bounding_client_rect());
                                        let (x, y) = r.map(|r| (r.left(), r.bottom() + 6.0)).unwrap_or((40.0, 80.0));
                                        f.status_menu.set(Some((id.clone(), x, y)));
                                    }
                                }}
                            >
                                <span class=format!("fl-pill {}", col.pill)>{t(col.key)}</span>
                                <span class="fl-car"><Icon ico=Ico::ChevronDown size=12.0 /></span>
                            </button>
                            <span class="fl-bmpos">{format!("{k} of {} · {}", order.len(), t(col.key))}</span>
                        </div>
                        <span class="sp"></span>
                        <div class="fl-bmnav">
                            <button class="fl-btn fl-icon" title="Previous ticket (↑)" aria-label="Previous ticket" on:click=move |_| f.step_ticket(-1)>
                                <Icon ico=Ico::ArrowUp size=14.0 />
                            </button>
                            <button class="fl-btn fl-icon" title="Next ticket (↓)" aria-label="Next ticket" on:click=move |_| f.step_ticket(1)>
                                <Icon ico=Ico::ArrowDown size=14.0 />
                            </button>
                        </div>
                        <button class="fl-btn fl-icon fl-bmx" title="Close (Esc)" aria-label="Close" on:click=move |_| f.close_ticket()>
                            <Icon ico=Ico::X size=14.0 />
                        </button>
                    </div>
                    <div class="fl-ihead fl-mhead"><Head item=it.clone() /></div>
                    <div class="fl-ibody">
                        <Content item=it.clone() />
                        <Thread item=it.id.clone() />
                    </div>
                </section>
                <super::board::StatusMenu />
            }
        })
    }
}

/// The Archive: searchable cards; one opens read-only with Restore to board.
#[component]
pub fn ArchiveView() -> impl IntoView {
    let f = store();
    let list = move || {
        let q = f.archive_query.get().trim().to_lowercase();
        let q = q.trim_start_matches('#').to_owned();
        let mut v: Vec<Item> = f
            .archive
            .get()
            .into_iter()
            .filter(|it| {
                q.is_empty()
                    || format!(
                        "#{} {} {}",
                        it.id,
                        it.title,
                        it.area.clone().unwrap_or_default()
                    )
                    .to_lowercase()
                    .contains(&q)
            })
            .collect();
        v.sort_by(|a, b| b.archived_at.cmp(&a.archived_at));
        v
    };
    view! {
        <section class="fl-arch" aria-label="Archived tickets">
            <div class="fl-artop">
                <input class="fl-input fl-search" type="search" autocomplete="off"
                    placeholder=move || t("fl.archive_search")
                    prop:value=move || f.archive_query.get()
                    on:input=move |e| f.archive_query.set(event_target_value(&e)) />
                <span class="fl-arn">{move || t_with("fl.archived_n", &[("n", &list().len().to_string())])}</span>
            </div>
            <div class="fl-arl">
                {move || {
                    let l = list();
                    if l.is_empty() {
                        return view! { <div class="fl-arempty">{t("fl.archive_empty")}</div> }.into_any();
                    }
                    l.into_iter().map(|it| {
                        let id = it.id.clone();
                        let th = it.thumb();
                        view! {
                            <button class="fl-ac" on:click=move |_| { f.open_archived.set(Some(id.clone())); push(&id); }>
                                {th.map(|s| view! { <div class="fl-th"><Img src=s /></div> })}
                                <div class="fl-am">
                                    <span class="code">{format!("#{}", it.reference())}</span>
                                    <Pill status=it.status.clone() />
                                    <span class="sp"></span>
                                    {it.archived_at.clone().map(|a| view! { <Ago at=a /> })}
                                </div>
                                <div class="fl-at">{it.title.clone()}</div>
                                <div class="fl-af"><span class="ar">{it.area_text().unwrap_or_else(|| it.project())}</span></div>
                            </button>
                        }
                    }).collect_view().into_any()
                }}
            </div>
        </section>
    }
}

pub(super) fn push(id: &str) {
    // Same routing as live tickets: the router reopens it from the archive.
    let f = store();
    f.open_archived.set(Some(id.to_owned()));
    if let Some(w) = web_sys::window() {
        let href = super::ticket_url(id);
        if let Ok(h) = w.history() {
            let _ = h.push_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&href));
        }
    }
}

/// An archived ticket, read-only, with Restore and Previous/Next.
#[component]
pub fn ArchivedModal() -> impl IntoView {
    let f = store();
    let item = Memo::new(move |_| {
        let id = f.open_archived.get()?;
        f.archive.with(|l| l.iter().find(|i| i.id == id).cloned())
    });
    let step = move |d: i32| {
        let l = f.archive.get_untracked();
        if l.is_empty() {
            return;
        }
        let cur = f.open_archived.get_untracked();
        let k = cur
            .and_then(|c| l.iter().position(|x| x.id == c))
            .map(|k| (k as i32 + d).rem_euclid(l.len() as i32) as usize)
            .unwrap_or(0);
        f.open_archived.set(Some(l[k].id.clone()));
    };
    move || {
        item.get().map(|it| {
            let id = it.id.clone();
            let chat = f.chat_of(&it.id);
            view! {
                <div class="fl-bmback" on:click=move |_| f.close_ticket()></div>
                <section class="fl-item fl-modal open fl-arcm" role="dialog" aria-modal="true">
                    <div class="fl-bmbar">
                        <Pill status=it.status.clone() />
                        <span class="fl-bmpos">{t("fl.archived")}</span>
                        <span class="sp"></span>
                        <button class="fl-btn fl-secondary" on:click=move |_| f.restore_item(&id)>{t("fl.restore")}</button>
                        <div class="fl-bmnav">
                            <button class="fl-btn fl-icon" aria-label="Previous" on:click=move |_| step(-1)><Icon ico=Ico::ArrowUp size=14.0 /></button>
                            <button class="fl-btn fl-icon" aria-label="Next" on:click=move |_| step(1)><Icon ico=Ico::ArrowDown size=14.0 /></button>
                        </div>
                        <button class="fl-btn fl-icon fl-bmx" aria-label="Close" on:click=move |_| f.close_ticket()><Icon ico=Ico::X size=14.0 /></button>
                    </div>
                    <div class="fl-ihead fl-mhead">
                        <span class="fl-num">{format!("#{}", it.id)}</span>
                        <span class="fl-title">{it.title.clone()}</span>
                    </div>
                    <div class="fl-ibody">
                        <Content item=it.clone() />
                        <div class="fl-fb fl-athread">
                            <div class="fl-fbtop"><h3>{t("fl.chat")}</h3></div>
                            <div class="fl-thread">
                                {if chat.is_empty() {
                                    view! { <div class="fl-emptyc">{t("fl.no_messages")}</div> }.into_any()
                                } else {
                                    chat.iter().enumerate().map(|(i, m)| {
                                        let prev = i.checked_sub(1).map(|p| chat[p].clone());
                                        view! { <super::thread::MsgView item=it.id.clone() m=m.clone() prev=prev /> }
                                    }).collect_view().into_any()
                                }}
                            </div>
                        </div>
                    </div>
                </section>
            }
        })
    }
}

/// Assign popover (`asgPop`): people with checkboxes; syncs to GitHub on the daemon.
#[component]
pub fn AssignPop() -> impl IntoView {
    let f = store();
    let busy = RwSignal::new(false);
    let outside = window_event_listener(leptos::ev::pointerdown, move |e| {
        if f.assign.get_untracked().is_none() {
            return;
        }
        let inside = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .is_some_and(|t| t.closest(".fl-asgpop, .fl-hasg").ok().flatten().is_some());
        if !inside {
            f.assign.set(None);
        }
    });
    on_cleanup(move || outside.remove());
    move || {
        f.assign.get().map(|(id, x, y)| {
            let it = f.item(&id);
            let cur = it.as_ref().map(|i| i.assignees.clone()).unwrap_or_default();
            let people = f.people.get();
            let mut names: Vec<String> = people.iter().map(|p| p.name.clone()).collect();
            for c in &cur {
                if !names.contains(c) {
                    names.push(c.clone());
                }
            }
            let gh_synced = it.as_ref().and_then(|i| i.github.as_ref()).is_some_and(|g| !g["number"].is_null());
            let vw = web_sys::window().and_then(|w| w.inner_width().ok()).and_then(|v| v.as_f64()).unwrap_or(1200.0);
            let left = x.min(vw - 230.0).max(8.0);
            view! {
                <div class="fl-asgpop" role="dialog" aria-label="Assignees" style=format!("left:{left}px;top:{y}px")>
                    <div class="ah">{format!("Assign #{id}{}", if gh_synced { " · syncs to GitHub" } else { "" })}</div>
                    {if names.is_empty() {
                        view! { <div class="ae">{t("fl.no_people")}</div> }.into_any()
                    } else {
                        names.into_iter().map(|n| {
                            let gh = people.iter().find(|p| p.name == n).and_then(|p| p.github.clone());
                            let on = cur.contains(&n);
                            let (id, n2, cur) = (id.clone(), n.clone(), cur.clone());
                            view! {
                                <label>
                                    <input type="checkbox" checked=on disabled=move || busy.get() on:change=move |e| {
                                        let want_on = event_target_checked(&e);
                                        let mut want: Vec<String> = cur.iter().filter(|x| **x != n2).cloned().collect();
                                        if want_on { want.push(n2.clone()); }
                                        let id = id.clone();
                                        busy.set(true);
                                        leptos::task::spawn_local(async move {
                                            if let Err(err) = f.assign(id, want).await {
                                                f.toast(format!("Could not change assignees: {err}"), false);
                                            }
                                            busy.set(false);
                                        });
                                    } />
                                    <Avatar name=n.clone() />
                                    <span>{n.clone()}</span>
                                    {gh.map(|g| view! { <small>{if g == n { "GitHub".to_owned() } else { format!("@{g}") }}</small> })}
                                </label>
                            }
                        }).collect_view().into_any()
                    }}
                </div>
            }
        })
    }
}
