//! Render viewer: Before | After | Compare | Diff, side by side or stacked to fit, click to
//! zoom (scrollable stage, sticky BEFORE/AFTER badges), arrows step renders and items, swipe on
//! touch, Escape closes. Attachment images open single-sided without the tabs.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use super::Img;
use crate::components::{Ico, Icon};
use crate::i18n::t;
use crate::state::feedback_loop::{store, LbTab};

const TABS: [LbTab; 4] = [LbTab::Before, LbTab::After, LbTab::Compare, LbTab::Diff];

fn tab_key(t: LbTab) -> &'static str {
    match t {
        LbTab::Before => "fl.lb.before",
        LbTab::After => "fl.lb.after",
        LbTab::Compare => "fl.lb.compare",
        LbTab::Diff => "fl.lb.diff",
    }
}

/// Stack the pair when that shows them larger (the page's `layout()`).
pub fn stack(vw: f64, vh: f64, a: (f64, f64), b: (f64, f64)) -> bool {
    let (aw, ah) = (vw - 18.0, vh - 110.0);
    let gap = 8.0;
    let sr = (1f64).min(((aw - gap) / (a.0 + b.0)).min(ah / a.1.max(b.1)));
    let sc = (1f64).min((aw / a.0.max(b.0)).min((ah - gap) / (a.1 + b.1)));
    let portrait = vw < vh * 0.9 || vw < 720.0;
    if portrait {
        sc >= sr * 0.6
    } else {
        sc > sr * 1.15
    }
}

fn set_tab(tab: LbTab) {
    let f = store();
    f.lightbox.update(|l| {
        if let Some(l) = l {
            l.tab = tab;
            l.zoom = false;
        }
    });
}

fn step(d: i32) {
    let f = store();
    f.lightbox.update(|l| {
        if let Some(l) = l {
            let n = l.pairs.len() as i32;
            if n > 0 {
                l.at = (l.at as i32 + d).rem_euclid(n) as usize;
                l.zoom = false;
            }
        }
    });
}

fn cycle(d: i32) {
    let f = store();
    let Some(l) = f.lightbox.get_untracked() else {
        return;
    };
    if l.single {
        step(d);
        return;
    }
    let i = TABS.iter().position(|x| *x == l.tab).unwrap_or(0) as i32;
    set_tab(TABS[(i + d).rem_euclid(TABS.len() as i32) as usize]);
}

#[component]
pub fn Lightbox() -> impl IntoView {
    let f = store();
    let sizes = RwSignal::new([None::<(f64, f64)>; 2]);
    let resize = RwSignal::new(0u32);
    let stage = NodeRef::<leptos::html::Div>::new();
    let touch = StoredValue::new(None::<(f64, f64)>);
    let keys = window_event_listener(leptos::ev::keydown, move |e| {
        if f.lightbox.get_untracked().is_none() {
            return;
        }
        match e.key().as_str() {
            "Escape" => {
                e.prevent_default();
                e.stop_propagation();
                f.lightbox.set(None);
            }
            "ArrowLeft" => cycle(-1),
            "ArrowRight" => cycle(1),
            "ArrowUp" => {
                e.prevent_default();
                step(-1)
            }
            "ArrowDown" => {
                e.prevent_default();
                step(1)
            }
            _ => {}
        }
    });
    let rs = window_event_listener(leptos::ev::resize, move |_| resize.update(|n| *n += 1));
    on_cleanup(move || {
        keys.remove();
        rs.remove();
    });
    // New pair: forget sizes.
    Effect::new(move |_| {
        f.lightbox.with(|l| l.as_ref().map(|l| l.at));
        sizes.set([None, None]);
    });
    let on_load = move |side: usize| {
        move |e: leptos::ev::Event| {
            if let Some(img) = e
                .target()
                .and_then(|t| t.dyn_into::<web_sys::HtmlImageElement>().ok())
            {
                let wh = (img.natural_width() as f64, img.natural_height() as f64);
                sizes.update(|s| s[side] = Some(wh));
            }
        }
    };
    move || {
        f.lightbox.get().map(|l| {
            let p = l.pairs[l.at.min(l.pairs.len().saturating_sub(1))].clone();
            let tab = l.tab;
            let zoom = l.zoom;
            let sub = match tab {
                LbTab::Before => p.before_caption.clone(),
                LbTab::After => p.after_caption.clone(),
                _ => None,
            };
            let small = format!(
                "{}{} · {}/{}",
                p.caption,
                sub.map(|s| format!(" — {s}")).unwrap_or_default(),
                l.at + 1,
                l.pairs.len()
            );
            let fig = move |side: usize, src: Option<String>| {
                let (cls, badge) = if side == 0 { ("b", "BEFORE") } else { ("a", "AFTER") };
                match src {
                    Some(s) => view! {
                        <figure data-s=cls on:click=move |e: web_sys::MouseEvent| {
                            e.stop_propagation();
                            // Compare: open that side; otherwise toggle zoom at the click point.
                            if tab == LbTab::Compare {
                                set_tab(if side == 0 { LbTab::Before } else { LbTab::After });
                                return;
                            }
                            let el = stage.get_untracked();
                            let (fx, fy) = e.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()).map(|t| {
                                let r = t.get_bounding_client_rect();
                                ((e.client_x() as f64 - r.left()) / r.width(), (e.client_y() as f64 - r.top()) / r.height())
                            }).unwrap_or((0.5, 0.5));
                            f.lightbox.update(|l| if let Some(l) = l { l.zoom = !l.zoom });
                            if let Some(st) = el {
                                request_animation_frame(move || {
                                    let w = st.scroll_width() as f64;
                                    let h = st.scroll_height() as f64;
                                    st.set_scroll_left((w * fx - st.client_width() as f64 / 2.0) as i32);
                                    st.set_scroll_top((h * fy - st.client_height() as f64 / 2.0) as i32);
                                });
                            }
                        }>
                            {move || f.image(&s).map(|u| view! { <img src=u alt="" draggable="false" on:load=on_load(side) /> })}
                            <span class=format!("fl-side {cls}")>{badge}</span>
                        </figure>
                    }.into_any(),
                    None => view! {
                        <figure class="na" data-s=cls>
                            {if side == 0 { t("fl.lb.no_before") } else { t("fl.lb.no_after") }}
                            <span class=format!("fl-side {cls}")>{badge}</span>
                        </figure>
                    }.into_any(),
                }
            };
            let col = move || {
                resize.get();
                let [a, b] = sizes.get();
                let (vw, vh) = web_sys::window()
                    .map(|w| (
                        w.inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(1200.0),
                        w.inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(800.0),
                    ))
                    .unwrap_or((1200.0, 800.0));
                let d = (1280.0, 800.0);
                stack(vw, vh, a.or(b).unwrap_or(d), b.or(a).unwrap_or(d))
            };
            let (pb, pa) = (p.before.clone(), p.after.clone());
            let body = match tab {
                LbTab::Before => fig(0, pb).into_any(),
                LbTab::After => fig(1, pa).into_any(),
                LbTab::Compare => view! { {fig(0, pb)}{fig(1, pa)} }.into_any(),
                LbTab::Diff => match (pb, pa) {
                    (Some(b), Some(a)) => view! {
                        <figure class="fl-diff" title=move || t("fl.lb.diff_title")>
                            <Img src=b />
                            <span class="fl-diff-top"><Img src=a /></span>
                            <span class="fl-side d">"DIFF"</span>
                        </figure>
                    }.into_any(),
                    (b, a) => view! { {fig(0, b)}{fig(1, a)} }.into_any(),
                },
            };
            view! {
                <div class="fl-lb on" class:single=l.single role="dialog" aria-modal="true" aria-label="Render viewer"
                    on:click=move |_| f.lightbox.set(None)
                    on:touchstart=move |e: web_sys::TouchEvent| {
                        if let Some(t) = e.touches().get(0) { touch.set_value(Some((t.client_x() as f64, t.client_y() as f64))); }
                    }
                    on:touchend=move |e: web_sys::TouchEvent| {
                        let Some((sx, sy)) = touch.get_value() else { return };
                        touch.set_value(None);
                        if zoom || e.touches().length() > 0 { return; }
                        if let Some(t) = e.changed_touches().get(0) {
                            let (dx, dy) = (t.client_x() as f64 - sx, t.client_y() as f64 - sy);
                            if dx.abs() > 50.0 && dx.abs() > dy.abs() * 1.5 { step(if dx < 0.0 { 1 } else { -1 }); }
                        }
                    }
                >
                    <div class="fl-lbmodal" class:zoomed=zoom on:click=|e| e.stop_propagation()>
                        <div class="fl-lbar">
                            <button class="fl-btn fl-secondary" title="Previous item (↑)" on:click=move |_| step(-1)>
                                <Icon ico=Ico::ArrowUp size=13.0 /><span class="nav-t">{t("fl.prev")}</span>
                            </button>
                            <button class="fl-btn fl-secondary" title="Next item (↓)" on:click=move |_| step(1)>
                                <Icon ico=Ico::ArrowDown size=13.0 /><span class="nav-t">{t("fl.next")}</span>
                            </button>
                            <div class="fl-ttl"><b>{format!("#{}", p.item)}</b>" "{p.title.clone()}<small>{small}</small></div>
                            {(!l.single).then(|| view! {
                                <div class="fl-seg" role="tablist">
                                    {TABS.iter().map(|x| {
                                        let x = *x;
                                        view! { <button role="tab" class:sel=tab == x aria-selected=(tab == x).to_string() on:click=move |_| set_tab(x)>{t(tab_key(x))}</button> }
                                    }).collect_view()}
                                </div>
                            })}
                            <button class="fl-btn fl-icon" title="Close (Esc)" aria-label="Close" on:click=move |_| f.lightbox.set(None)>
                                <Icon ico=Ico::X size=14.0 />
                            </button>
                        </div>
                        <div class="fl-stage" node_ref=stage class:zoom=zoom class:col=move || tab == LbTab::Compare && !zoom && col()>
                            {body}
                        </div>
                        <div class="fl-hint">{t("fl.lb.hint")}</div>
                    </div>
                </div>
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::stack;

    #[test]
    fn wide_pairs_stack_on_portrait() {
        assert!(stack(400.0, 800.0, (1280.0, 800.0), (1280.0, 800.0)));
        assert!(!stack(1600.0, 900.0, (400.0, 800.0), (400.0, 800.0)));
    }
}
