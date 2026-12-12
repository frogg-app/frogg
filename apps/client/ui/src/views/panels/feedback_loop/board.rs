//! The Board: Backlog · To do · In progress · Review · Done (+ Blocked when any), cards with
//! thumbnail, agent and timer, drag and drop with a floating ghost and a drop line, keyboard
//! moves, and the status menu the ticket modal uses.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use super::{Avatars, Img, Working};
use crate::i18n::{t, t_with};
use crate::state::feedback_loop::{self as fl, store, Item, COLUMNS, COL_BLOCKED, COL_PROGRESS};

#[derive(Clone, PartialEq)]
struct Drag {
    id: String,
    title: String,
    from: usize,
    x: f64,
    y: f64,
    dx: f64,
    dy: f64,
    w: f64,
    /// Target (column, slot) under the pointer.
    over: Option<(usize, usize)>,
}

#[derive(Clone, Copy)]
struct Press {
    x: f64,
    y: f64,
}

/// Orders of the target column without the dragged card → the order that lands at `slot`.
fn order_at(col: &[Item], id: &str, slot: usize) -> f64 {
    let rest: Vec<f64> = col
        .iter()
        .enumerate()
        .filter(|(_, i)| i.id != id)
        .map(|(k, i)| i.order.unwrap_or((k + 1) as f64 * 1000.0))
        .collect();
    match (
        slot.checked_sub(1).and_then(|p| rest.get(p)),
        rest.get(slot),
    ) {
        (Some(a), Some(b)) => (a + b) / 2.0,
        (Some(a), None) => a + 1000.0,
        (None, Some(b)) => b - 1000.0,
        (None, None) => 1000.0,
    }
}

fn el_at(x: f64, y: f64) -> Option<web_sys::Element> {
    web_sys::window()?
        .document()?
        .element_from_point(x as f32, y as f32)
}

/// Column and slot under the pointer.
fn target(x: f64, y: f64, id: &str) -> Option<(usize, usize)> {
    let el = el_at(x, y)?;
    let col = el.closest(".fl-bcol").ok()??;
    let ci: usize = col.get_attribute("data-col")?.parse().ok()?;
    let cards = col.query_selector_all(".fl-tk[data-tk]").ok()?;
    let mut slot = 0;
    for i in 0..cards.length() {
        let Some(c) = cards
            .item(i)
            .and_then(|n| n.dyn_into::<web_sys::Element>().ok())
        else {
            continue;
        };
        if c.get_attribute("data-tk").as_deref() == Some(id) {
            continue;
        }
        let r = c.get_bounding_client_rect();
        if y > r.top() + r.height() / 2.0 {
            slot += 1;
        }
    }
    Some((ci, slot))
}

fn focus_card(id: &str) {
    if let Some(el) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| {
            d.query_selector(&format!(".fl-tk[data-tk=\"{id}\"]"))
                .ok()
                .flatten()
        })
        .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
    {
        let _ = el.focus();
    }
}

/// Whether a drop into `ci` is allowed for a card from `from`.
fn can_drop(from: usize, ci: usize) -> bool {
    ci == from || !COLUMNS[ci].to.is_empty()
}

/// Applies a drop: new column (if any) and the order at the slot.
fn drop_at(id: &str, from: usize, ci: usize, slot: usize) {
    let f = store();
    if !can_drop(from, ci) {
        return;
    }
    let cols = f.columns();
    let order = order_at(&cols[ci], id, slot);
    let to = (ci != from).then(|| COLUMNS[ci].to.to_owned());
    f.move_item(id.to_owned(), to, Some(order), false);
}

#[component]
pub fn Board() -> impl IntoView {
    let f = store();
    let drag = RwSignal::new(None::<Drag>);
    let press = RwSignal::new(None::<(String, Press)>);
    let no_click = StoredValue::new(0.0f64);
    let mv = window_event_listener(leptos::ev::pointermove, move |e| {
        let (x, y) = (e.client_x() as f64, e.client_y() as f64);
        if let Some(d) = drag.get_untracked() {
            let over = target(x, y, &d.id);
            drag.set(Some(Drag { x, y, over, ..d }));
            return;
        }
        let Some((id, p)) = press.get_untracked() else {
            return;
        };
        if (x - p.x).abs() + (y - p.y).abs() < 6.0 {
            return;
        }
        let Some(it) = f.item(&id) else { return };
        let r = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| {
                d.query_selector(&format!(".fl-tk[data-tk=\"{id}\"]"))
                    .ok()
                    .flatten()
            })
            .map(|e| e.get_bounding_client_rect());
        let (w, dx, dy) = r
            .map(|r| (r.width(), p.x - r.left(), p.y - r.top()))
            .unwrap_or((240.0, 20.0, 20.0));
        drag.set(Some(Drag {
            from: f.column(&it),
            title: it.title,
            id,
            x,
            y,
            dx,
            dy,
            w,
            over: None,
        }));
    });
    let up = window_event_listener(leptos::ev::pointerup, move |_| {
        press.set(None);
        if let Some(d) = drag.get_untracked() {
            drag.set(None);
            no_click.set_value(fl::now_ms() + 250.0);
            if let Some((ci, slot)) = d.over {
                drop_at(&d.id, d.from, ci, slot);
            }
        }
    });
    let esc = window_event_listener(leptos::ev::keydown, move |e| {
        if e.key() == "Escape" && drag.get_untracked().is_some() {
            drag.set(None);
            press.set(None);
        }
    });
    on_cleanup(move || {
        mv.remove();
        up.remove();
        esc.remove();
    });
    let body_class = move || {
        let bl = if f.columns()[COL_BLOCKED].is_empty() {
            ""
        } else {
            " hasbl"
        };
        let d = match drag.get() {
            Some(d) => match d.over {
                Some((ci, _)) if !can_drop(d.from, ci) => " dragging-tk nodrop-tk",
                _ => " dragging-tk",
            },
            None => "",
        };
        format!("fl-board{bl}{d}")
    };
    view! {
        <div class=body_class>
            {move || {
                let cols = f.columns();
                let has_bl = !cols[COL_BLOCKED].is_empty();
                let dc = f.done_collapsed.get();
                cols.into_iter().enumerate().filter(|(ci, _)| *ci != COL_BLOCKED || has_bl).map(|(ci, list)| {
                    let c = &COLUMNS[ci];
                    let n = list.len();
                    let collapsed = ci == 4 && dc;
                    let ids: Vec<String> = list.iter().map(|i| i.id.clone()).collect();
                    view! {
                        <section
                            class="fl-bcol"
                            class:blockedcol=ci == COL_BLOCKED
                            class:collapsed=collapsed
                            class:agentcol=c.to.is_empty()
                            class:drop=move || drag.with(|d| d.as_ref().is_some_and(|d| d.over.map(|o| o.0) == Some(ci) && can_drop(d.from, ci) && ci != d.from))
                            class:nodrop=move || drag.with(|d| d.as_ref().is_some_and(|d| d.over.map(|o| o.0) == Some(ci) && !can_drop(d.from, ci)))
                            data-col=ci.to_string()
                            aria-label=t(c.key)
                        >
                            <div class="fl-bch">
                                <span class=format!("fl-pill {}", c.pill)>{t(c.key)}</span>
                                {(ci == COL_PROGRESS).then(|| view! { <span class="fl-bnote" title=move || t("fl.progress_note_title")>{t("fl.progress_note")}</span> })}
                                {(ci == COL_BLOCKED).then(|| view! { <span class="fl-bnote">{t("fl.blocked_note")}</span> })}
                                <span class="sp"></span>
                                <span class="t-mono">{n}</span>
                                {(ci == 4).then(|| view! {
                                    {(n > 0).then(|| view! {
                                        <button class="fl-dc" title=move || t("fl.archive_all_title") on:click=move |_| {
                                            let msg = t_with("fl.archive_all_confirm", &[("n", &n.to_string())]);
                                            super::ask(super::super::util::Ask::new(t("fl.archive_all"), msg, t("fl.archive_all"), move || f.archive_done()));
                                        }>{t("fl.archive_all")}</button>
                                    })}
                                    <button class="fl-dc" on:click=move |_| f.toggle_done_collapsed()>
                                        {if collapsed { t("fl.show") } else { t("fl.hide") }}
                                    </button>
                                })}
                            </div>
                            {(n == 0 && !collapsed).then(|| view! { <div class="fl-bempty">{t("fl.col_empty")}</div> })}
                            {(!collapsed).then(|| list.into_iter().enumerate().map(|(k, it)| {
                                let id = it.id.clone();
                                let ids = ids.clone();
                                view! {
                                    {move || drag.with(|d| d.as_ref().is_some_and(|d| d.over == Some((ci, k)) && can_drop(d.from, ci) && d.id != id)).then(|| view! { <div class="fl-dropline"></div> })}
                                    <Card item=it.clone() ci=ci k=k ids=ids drag=drag press=press no_click=no_click />
                                }
                            }).collect_view())}
                            {move || drag.with(|d| d.as_ref().is_some_and(|d| d.over == Some((ci, n)) && can_drop(d.from, ci))).then(|| view! { <div class="fl-dropline"></div> })}
                        </section>
                    }
                }).collect_view()
            }}
            {move || drag.get().map(|d| view! {
                <div class="fl-tk fl-tk-ghost" style=format!("left:{}px;top:{}px;--w:{}px", d.x - d.dx, d.y - d.dy, d.w)>
                    <span class="fl-tt">{d.title}</span>
                </div>
            })}
        </div>
    }
}

#[component]
fn Card(
    item: Item,
    ci: usize,
    k: usize,
    ids: Vec<String>,
    drag: RwSignal<Option<Drag>>,
    press: RwSignal<Option<(String, Press)>>,
    no_click: StoredValue<f64>,
) -> impl IntoView {
    let f = store();
    let id = item.id.clone();
    let (i1, i2, i3, i4) = (id.clone(), id.clone(), id.clone(), id.clone());
    let excerpt = item.text().map(|t| {
        t.lines()
            .map(|l| l.trim_start_matches(['#', '-', '*', ' ']).trim())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    });
    let (open_fb, _) = f.feedback_counts(&item.id);
    let last = f.last_state(&item.id);
    let n_att = item.attachments.len();
    let block = (item.status == "blocked")
        .then(|| item.status_note.clone())
        .flatten();
    let cur = move || f.open.get().as_deref() == Some(i4.as_str());
    let on_key = move |e: web_sys::KeyboardEvent| {
        let key = e.key();
        let shift = e.shift_key();
        let cols = f.columns();
        let col_ids = |c: usize| cols[c].iter().map(|i| i.id.clone()).collect::<Vec<_>>();
        match key.as_str() {
            "Enter" | " " => {
                e.prevent_default();
                f.open_ticket(&i3);
            }
            "ArrowUp" | "ArrowDown" | "Home" | "End" => {
                e.prevent_default();
                let len = ids.len();
                let j = match key.as_str() {
                    "ArrowUp" => k.saturating_sub(1),
                    "ArrowDown" => (k + 1).min(len.saturating_sub(1)),
                    "Home" => 0,
                    _ => len.saturating_sub(1),
                };
                if shift {
                    if j != k {
                        drop_at(&i3, ci, ci, j);
                    }
                    let id = i3.clone();
                    request_animation_frame(move || focus_card(&id));
                } else if let Some(t) = ids.get(j) {
                    focus_card(t);
                }
            }
            "ArrowLeft" | "ArrowRight" => {
                e.prevent_default();
                let step: i32 = if key == "ArrowLeft" { -1 } else { 1 };
                let mut c = ci as i32 + step;
                if shift {
                    while c >= 0 && (c as usize) < COL_BLOCKED && COLUMNS[c as usize].to.is_empty()
                    {
                        c += step;
                    }
                    if c >= 0 && (c as usize) < COL_BLOCKED {
                        let slot = col_ids(c as usize).len().min(k);
                        drop_at(&i3, ci, c as usize, slot);
                        let id = i3.clone();
                        request_animation_frame(move || focus_card(&id));
                    }
                } else {
                    while c >= 0 && (c as usize) < COLUMNS.len() && col_ids(c as usize).is_empty() {
                        c += step;
                    }
                    if c >= 0 && (c as usize) < COLUMNS.len() {
                        let l = col_ids(c as usize);
                        if let Some(t) = l.get(k.min(l.len().saturating_sub(1))) {
                            focus_card(t);
                        }
                    }
                }
            }
            _ => {}
        }
    };
    view! {
        <div
            class="fl-tk"
            class:cur=cur
            class:dragging=move || drag.with(|d| d.as_ref().is_some_and(|d| d.id == i1))
            data-tk=id.clone()
            role="button"
            tabindex="0"
            aria-label=format!("#{} {}", item.id, item.title)
            aria-keyshortcuts="Shift+ArrowLeft Shift+ArrowRight Shift+ArrowUp Shift+ArrowDown"
            on:pointerdown=move |e| {
                if e.button() != 0 { return; }
                press.set(Some((i2.clone(), Press { x: e.client_x() as f64, y: e.client_y() as f64 })));
            }
            on:click=move |_| {
                if fl::now_ms() < no_click.get_value() { return; }
                f.open_ticket(&id);
            }
            on:keydown=on_key
        >
            {item.thumb().map(|s| view! { <div class="fl-th"><Img src=s /></div> })}
            <div class="fl-tm1">
                <span class="fl-code">{format!("#{}", item.reference())}</span>
                <span class="fl-ptag">{item.project()}</span>
                <span class="sp"></span>
                {item.updated_at.clone().map(|u| view! { <span class="ago"><super::Ago at=u /></span> })}
            </div>
            <div class="fl-tt">{item.title.clone()}</div>
            {block.map(|b| view! { <span class="fl-blw"><b>{t("fl.st.blocked")}": "</b>{b}</span> })}
            {excerpt.map(|x| view! { <div class="fl-ex">{x}</div> })}
            <div class="fl-bd">
                <Working item=item.id.clone() />
                <Avatars names=item.assignees.clone() />
                {(open_fb > 0).then(|| view! { <span class="fl-fbb">{format!("{open_fb} open")}</span> })}
                {(last.as_deref() == Some("in-review")).then(|| view! { <span class="fl-rvb">{t("fl.st.in_review")}</span> })}
                {(n_att > 0).then(|| view! { <span class="fl-tatt">{format!("📎 {n_att}")}</span> })}
                {f.active_agent(&item.id).is_some().then(|| view! { <span class="fl-adot" title="Agent working"></span> })}
            </div>
        </div>
    }
}

/// Move-to-column menu (`stmenu`) for the open ticket: arrows, Enter, Escape.
#[component]
pub fn StatusMenu() -> impl IntoView {
    let f = store();
    let sel = RwSignal::new(0usize);
    let menu = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        if let Some((id, _, _)) = f.status_menu.get() {
            let cur = f.item(&id).map(|i| f.column(&i)).unwrap_or(0);
            sel.set(cur);
            request_animation_frame(move || {
                if let Some(m) = menu.get_untracked() {
                    let _ = m.focus();
                }
            });
        }
    });
    let outside = window_event_listener(leptos::ev::pointerdown, move |e| {
        if f.status_menu.get_untracked().is_none() {
            return;
        }
        let inside = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .is_some_and(|t| t.closest(".fl-stmenu, .fl-bmst").ok().flatten().is_some());
        if !inside {
            f.status_menu.set(None);
        }
    });
    on_cleanup(move || outside.remove());
    let pick = move |i: usize| {
        let Some((id, _, _)) = f.status_menu.get_untracked() else {
            return;
        };
        let to = COLUMNS[i].to;
        if to.is_empty() {
            return;
        }
        f.status_menu.set(None);
        f.move_item(id, Some(to.to_owned()), None, false);
    };
    move || {
        f.status_menu.get().map(|(id, x, y)| {
            let cur = f.item(&id).map(|i| f.column(&i)).unwrap_or(0);
            view! {
                <div class="fl-stmenu" role="listbox" aria-label="Move to column" tabindex="-1" node_ref=menu
                    style=format!("left:{x}px;top:{y}px")
                    on:keydown=move |e: web_sys::KeyboardEvent| {
                        let n = COLUMNS.len();
                        match e.key().as_str() {
                            "ArrowDown" => { e.prevent_default(); sel.update(|s| *s = (*s + 1) % n); }
                            "ArrowUp" => { e.prevent_default(); sel.update(|s| *s = (*s + n - 1) % n); }
                            "Home" => { e.prevent_default(); sel.set(0); }
                            "End" => { e.prevent_default(); sel.set(n - 1); }
                            "Enter" | " " => { e.prevent_default(); pick(sel.get_untracked()); }
                            "Escape" | "Tab" => { e.prevent_default(); e.stop_propagation(); f.status_menu.set(None); }
                            _ => {}
                        }
                    }
                >
                    {COLUMNS.iter().enumerate().map(|(i, c)| {
                        let dis = c.to.is_empty();
                        view! {
                            <div role="option" class="fl-sto" class:dis=dis class:focus=move || sel.get() == i
                                aria-selected=(i == cur).to_string() aria-disabled=dis.to_string()
                                title=dis.then(|| t("fl.set_by_agents_title"))
                                on:click=move |_| pick(i) on:mouseenter=move |_| sel.set(i)>
                                <span class=format!("fl-pill {}", c.pill)>{t(c.key)}</span>
                                {dis.then(|| view! { <span class="hint">{t("fl.set_by_agents")}</span> })}
                                <span class="ck" class:on=i == cur>"✓"</span>
                            </div>
                        }
                    }).collect_view()}
                </div>
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn it(id: &str, order: f64) -> Item {
        Item {
            id: id.into(),
            order: Some(order),
            ..Default::default()
        }
    }

    #[test]
    fn order_between_neighbours() {
        let col = vec![it("a", 1000.0), it("b", 2000.0), it("c", 3000.0)];
        assert_eq!(order_at(&col, "x", 0), 0.0);
        assert_eq!(order_at(&col, "x", 1), 1500.0);
        assert_eq!(order_at(&col, "x", 3), 4000.0);
        assert_eq!(order_at(&col, "a", 2), 4000.0);
        assert_eq!(order_at(&[], "x", 0), 1000.0);
    }

    #[test]
    fn drops_follow_the_columns() {
        assert!(can_drop(0, 1));
        assert!(!can_drop(0, COL_PROGRESS));
        assert!(can_drop(COL_PROGRESS, COL_PROGRESS));
        assert!(!can_drop(0, COL_BLOCKED));
    }
}
