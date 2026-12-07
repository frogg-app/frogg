//! The open session's chat (ui-next `components/Chat.tsx`): header, sub-work strip, the timeline
//! (windowed, bottom-anchored, with load-earlier), pending permissions, the live activity line
//! and the composer.

mod attention;
mod chips;
mod ci_cards;
pub mod composer;
mod composer_size;
mod devserver;
mod item;
mod lightbox;
mod notices;
mod permission;
mod queued;
mod relay;
pub(crate) mod reveal;
mod sender;
pub mod session_menu;
pub mod session_state;
pub(crate) mod subwork;
mod tool;

use frogg_client_core::DaemonClient;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use crate::components::{Ico, Icon, StatusGlyph};
use crate::shell::toast::{Toast, ToastKind};
use crate::state::timeline::{self, Entry};
use crate::state::{bucket_of, Bucket, Conn};

pub use composer::Composer;
// For the composer's agent controls (slice 7b places them).
#[allow(unused_imports)]
pub use chips::{AccountChip, ProviderChip};
pub use item::TimelineItem;
pub use lightbox::Lightbox;
pub use notices::{ComposerNotices, Viewers};
pub use permission::PermissionCard;

/// Rows rendered at first; "Show earlier" widens the window before asking the host for more.
const WINDOW: usize = 120;
const WINDOW_STEP: usize = 100;
/// Within this distance of the bottom the view follows new content.
const PIN_PX: i32 = 48;
/// Within this many px of the end a resize keeps the view at the end.
const SLACK_PX: i32 = 24;

/// How deep the scroll-lock anchor descends from a row towards the element at the top edge.
const ANCHOR_DEPTH: usize = 24;

/// Whole-pixel scrollTop correction that puts an anchor drifted from `saved` to `now` (both
/// offsets from the scroller's top edge) back where it was.
fn anchor_drift(saved: f64, now: f64) -> i32 {
    (now - saved).round() as i32
}

/// Layout top in document coordinates: the offsetTop chain, which ignores transforms (a row's
/// enter animation slides it a few px without moving anything else) and scroll positions.
fn layout_top(el: &web_sys::HtmlElement) -> f64 {
    use wasm_bindgen::JsCast;
    let mut y = 0.0;
    let mut cur = Some(el.clone());
    while let Some(c) = cur {
        y += f64::from(c.offset_top());
        cur = c
            .offset_parent()
            .and_then(|p| p.dyn_into::<web_sys::HtmlElement>().ok());
    }
    y
}

/// False for absolutely positioned, fixed and sticky elements (beams, sweeps, overlays): they
/// do not move with the content around them, so they make poor anchors.
fn in_flow(el: &web_sys::HtmlElement) -> bool {
    let Some(style) = web_sys::window().and_then(|w| w.get_computed_style(el).ok().flatten())
    else {
        return true;
    };
    !matches!(
        style.get_property_value("position").as_deref(),
        Ok("absolute" | "fixed" | "sticky")
    )
}

const PARENT_LABEL: &str = "frogg.parent-agent-id";

pub(crate) fn toast_err(title: &str, e: impl std::fmt::Display) {
    crate::state::get()
        .toasts
        .push(Toast::new(ToastKind::Error, title).detail(e.to_string()));
}

/// The active host's client, or a toast saying there is none.
pub(crate) fn client_or_toast() -> Option<DaemonClient> {
    let c = crate::state::get().conn.client();
    if c.is_none() {
        toast_err("Not connected", "Not connected to a host");
    }
    c
}

pub fn provider_label(p: &str) -> String {
    match p {
        "claude" => "Claude".into(),
        "codex" => "Codex".into(),
        "gemini" => "Gemini".into(),
        "opencode" => "OpenCode".into(),
        "copilot" => "Copilot".into(),
        "cursor" => "Cursor".into(),
        "amp" => "Amp".into(),
        other => {
            let mut c = other.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        }
    }
}

fn bucket_text(b: Bucket) -> &'static str {
    match b {
        Bucket::Needs => "Needs you",
        Bucket::Failed => "Failed",
        Bucket::Review => "Ready to review",
        Bucket::Working => "Working",
        Bucket::Idle => "Idle",
    }
}

/// What the agent is doing now, from the last timeline row.
fn activity(last: Option<&Entry>, waiting: bool) -> String {
    if waiting {
        return "Waiting for you".into();
    }
    match last {
        Some(e) if e.kind() == "tool_call" && e.str("status") == Some("running") => {
            let d = e
                .item
                .get("detail")
                .and_then(|d| d.get("type"))
                .and_then(Value::as_str);
            match d {
                Some("shell") => "Running a command".into(),
                Some("read") => "Reading files".into(),
                Some("edit") => "Editing".into(),
                Some("write") => "Writing".into(),
                Some("search") => "Searching".into(),
                Some("fetch") => "Fetching".into(),
                Some("sub_agent") => "Running a subagent".into(),
                _ => format!("Using {}", e.str("name").unwrap_or("a tool")),
            }
        }
        Some(e) if e.kind() == "assistant_message" => "Writing".into(),
        _ => "Thinking".into(),
    }
}

/// The open session's chat. `agent_id` is on the active host.
#[component]
pub fn Chat(
    agent_id: String,
    #[prop(optional_no_strip)] on_back: Option<Callback<()>>,
) -> impl IntoView {
    let app = crate::state::get();
    let host = app.hosts.active_id.get_untracked().unwrap_or_default();
    let tl = timeline::get(&host, &agent_id);
    let id = StoredValue::new(agent_id.clone());

    let session = {
        let h = host.clone();
        Memo::new(move |_| app.agents.get(&h, &id.get_value()))
    };
    tool::provide_image_root(
        host.clone(),
        Signal::derive(move || session.with(|s| s.as_ref().map(|s| s.agent.cwd.clone()))),
    );
    let online = Memo::new(move |_| app.conn.active_link().conn == Conn::Online);
    let provider = Memo::new(move |_| {
        session
            .get()
            .map(|s| provider_label(&s.agent.provider))
            .unwrap_or_default()
    });
    let running = Memo::new(move |_| session.get().is_some_and(|s| s.agent.status == "running"));
    let perms = Memo::new(move |_| {
        session
            .get()
            .map(|s| s.agent.pending_permissions)
            .unwrap_or_default()
    });
    let work = subwork::SubWork::new();
    // Tool rows settle calls the timeline left "running" once the agent is no longer working.
    provide_context(subwork::TurnLive(Signal::derive(move || {
        session.with(|s| {
            s.as_ref()
                .map(|s| matches!(s.agent.status.as_str(), "running" | "initializing"))
        })
    })));

    // Subscribe and fetch the tail whenever the host is (back) online; drop the listeners on
    // close or before the next connection's.
    let listeners = StoredValue::new_local(None::<(DaemonClient, u64, u64)>);
    let drop_listeners = move || {
        if let Some((c, a, b)) = listeners.try_update_value(Option::take).flatten() {
            c.unsubscribe(a);
            c.unsubscribe(b);
        }
    };
    {
        let tl = tl.clone();
        let host = host.clone();
        Effect::new(move |_| {
            let on = online.get();
            // A host switch or a new route swaps the client: listen on the new one.
            app.hosts.active_id.track();
            let _ = app.conn.active_link().server_id;
            drop_listeners();
            if !on {
                return;
            }
            let Some(client) = app.conn.client() else {
                return;
            };
            let agent = id.get_value();
            let a = timeline::listen(&client, tl.clone(), agent.clone());
            let b = subwork::listen(&client, host.clone(), agent.clone(), work);
            listeners.set_value(Some((client.clone(), a, b)));
            work.load(&client, &agent);
            spawn_local(timeline::open(client, tl.clone(), agent));
        });
    }
    on_cleanup(drop_listeners);
    // Seen = open in a visible, focused window (ui-next `daemon/attention.ts`): clears "Ready to
    // review" on open, on returning to the window and on a finish in front of the user; typing
    // clears it too (below). Permission requests are answered, never marked read. One request per
    // raised flag (agent + attentionTimestamp) while it is in flight.
    let window_active = RwSignal::new(attention::window_active());
    {
        let update = move || window_active.set(attention::window_active());
        let a = window_event_listener(leptos::ev::focus, move |_| update());
        let b = window_event_listener(leptos::ev::blur, move |_| update());
        let c = window_event_listener(leptos::ev::visibilitychange, move |_| update());
        on_cleanup(move || {
            a.remove();
            b.remove();
            c.remove();
        });
    }
    let mark_seen = move || {
        let Some(s) = session.get_untracked() else {
            return;
        };
        if !online.get_untracked() {
            return;
        }
        attention::clear(&s.agent);
    };
    Effect::new(move |_| {
        session.track();
        if online.get() && window_active.get() {
            mark_seen();
        }
    });

    // Windowing: the newest `window` rows render; older ones wait behind "Show earlier".
    let window = RwSignal::new(WINDOW);
    let rows = tl.rows.clone();
    let visible = Signal::derive(move || {
        let w = window.get();
        rows.with(|r| r[r.len().saturating_sub(w)..].to_vec())
    });
    let rows = tl.rows.clone();
    let hidden = move || rows.with(Vec::len).saturating_sub(window.get());
    let rows = tl.rows.clone();
    let last_key = Memo::new(move |_| rows.with(|r| r.last().map(|x| x.uid)));
    let rows = tl.rows.clone();
    provide_context(queued::QueuedRows(Memo::new(move |_| {
        let run = running.get();
        rows.with(|r| queued::queued_uids(r, run))
    })));
    let viewer = sender::viewer_memo();
    let all_rows = tl.rows.clone();
    provide_context(sender::SenderCtx {
        viewer,
        runs: Memo::new(move |_| visible.with(|r| sender::row_runs(r))),
        shared: Memo::new(move |_| {
            let v = viewer.get();
            all_rows.with(|r| sender::has_others(r, v.as_ref()))
        }),
    });

    // Bottom anchoring: follow new content while pinned; keep the view still when rows are
    // added above.
    let scroller = NodeRef::<leptos::html::Div>::new();
    let pinned = StoredValue::new(true);
    let restore_from_bottom = StoredValue::new(None::<i32>);
    let last_top = StoredValue::new(0i32);
    // Scrolled off the end, an element crossing the top edge and its offset from it. Any
    // layout change (rows above growing, streaming text, images) shifts scrollTop by the
    // anchor's drift so what is on screen stays put. Done by hand rather than with
    // `overflow-anchor` (unsupported in WebKit, and it fights the pin to the end).
    // The anchor is a path from the top-level row down to the deepest in-flow element crossing
    // the top edge, so growth inside a tall row above the fold moves it; it is held by the
    // deepest entry still in the document. Offsets are layout positions (offsetTop), so enter
    // animations' transforms are not read as drift, and out-of-flow decorations are skipped.
    let anchor = StoredValue::new_local(Vec::<(web_sys::HtmlElement, f64)>::new());
    let capture_anchor = move |el: &web_sys::HtmlElement| {
        use wasm_bindgen::JsCast;
        let base = layout_top(el) + f64::from(el.scroll_top());
        let mut path = Vec::new();
        let mut row = el
            .first_element_child()
            .and_then(|b| b.first_element_child());
        while let Some(r) = row {
            let next = r.next_element_sibling();
            let Ok(h) = r.dyn_into::<web_sys::HtmlElement>() else {
                row = next;
                continue;
            };
            let off = layout_top(&h) - base;
            if h.offset_height() > 0 && off + f64::from(h.offset_height()) > 0.0 && in_flow(&h) {
                row = h.first_element_child();
                path.push((h, off));
                if path.len() >= ANCHOR_DEPTH {
                    break;
                }
            } else {
                row = next;
            }
        }
        let _ = anchor.try_set_value(path);
    };
    // Applies the anchor's drift; true when it moved the view.
    let hold_anchor = move |el: &web_sys::HtmlElement| -> bool {
        let Some((r, off)) = anchor
            .try_with_value(|p| p.iter().rev().find(|(r, _)| r.is_connected()).cloned())
            .flatten()
        else {
            capture_anchor(el);
            return false;
        };
        let now = layout_top(&r) - layout_top(el) - f64::from(el.scroll_top());
        let drift = anchor_drift(off, now);
        if drift != 0 {
            el.set_scroll_top(el.scroll_top() + drift);
            last_top.set_value(el.scroll_top());
        }
        capture_anchor(el);
        drift != 0
    };
    // Only a move up unpins. The scroll event from our own jump to the end lands a frame later,
    // after streamed content has grown again, so its gap can exceed PIN_PX without the user
    // having moved; reading that as "scrolled away" stopped the view following.
    let on_scroll = move |_| {
        if let Some(el) = scroller.get_untracked() {
            let top = el.scroll_top();
            let gap = el.scroll_height() - top - el.client_height();
            let prev = last_top.try_get_value().unwrap_or(top);
            if gap < PIN_PX {
                pinned.set_value(true);
            } else if top < prev {
                pinned.set_value(false);
            }
            last_top.set_value(top);
            if pinned.get_value() {
                anchor.set_value(Vec::new());
            } else if top == prev && anchor.with_value(|a| !a.is_empty()) {
                // The event from our own correction lands a frame later, possibly after more
                // layout change (a clamp settling, a streamed delta). Re-baselining here would
                // swallow that change; hold it instead.
                hold_anchor(&el);
            } else {
                capture_anchor(&el);
            }
        }
    };
    let keep_place = move || {
        if let Some(el) = scroller.get_untracked() {
            restore_from_bottom.set_value(Some(el.scroll_height() - el.scroll_top()));
        }
    };
    {
        let tick = tl.tick.clone();
        Effect::new(move |_| {
            tick.track();
            window.track();
            perms.track();
            running.track();
            request_animation_frame(move || {
                let Some(el) = scroller.try_get_untracked().flatten() else {
                    return;
                };
                if let Some(from_bottom) =
                    restore_from_bottom.try_update_value(Option::take).flatten()
                {
                    el.set_scroll_top(el.scroll_height() - from_bottom);
                    capture_anchor(&el);
                } else if pinned.try_get_value().unwrap_or(false) {
                    el.set_scroll_top(el.scroll_height());
                } else {
                    hold_anchor(&el);
                }
            });
        });
    }
    // Content that grows after layout (images loading, clamps opening) and a viewport that
    // shrinks (composer growing, keyboard up) keep the distance from the end; within SLACK of
    // the end the view stays pinned (ui-next `useBottomAnchor`).
    {
        use wasm_bindgen::closure::Closure;
        use wasm_bindgen::JsCast;
        let last = StoredValue::new((0i32, 0i32));
        let observer =
            StoredValue::new_local(None::<(web_sys::ResizeObserver, Closure<dyn FnMut()>)>);
        Effect::new(move |_| {
            let Some(el) = scroller.get() else { return };
            // A new scroller replaces the observer; the old one must stop calling a dropped closure.
            if let Some((ro, _)) = observer.try_update_value(Option::take).flatten() {
                ro.disconnect();
            }
            let body = el.first_element_child();
            let el2 = el.clone();
            let cb = Closure::<dyn FnMut()>::new(move || {
                let (h, content) = (el2.client_height(), el2.scroll_height());
                // Delivered after a frame: the view may be gone by then.
                let Some((ph, pc)) = last.try_get_value() else {
                    return;
                };
                if ph != 0 && (h != ph || content != pc) {
                    let gap = (pc - ph - el2.scroll_top()).max(0);
                    if gap <= SLACK_PX || pinned.try_get_value().unwrap_or(false) {
                        el2.set_scroll_top(content);
                    } else {
                        // Locked: what is on screen stays where it is; growth only adds height.
                        hold_anchor(&el2);
                    }
                }
                let _ = last.try_set_value((el2.client_height(), el2.scroll_height()));
            });
            if let Ok(ro) = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref()) {
                ro.observe(&el);
                if let Some(b) = body {
                    ro.observe(&b);
                }
                observer.set_value(Some((ro, cb)));
            }
        });
        on_cleanup(move || {
            if let Some((ro, _)) = observer.try_update_value(Option::take).flatten() {
                ro.disconnect();
            }
        });
    }
    let show_earlier = {
        let tl = tl.clone();
        move || {
            keep_place();
            let total = tl.rows.with_untracked(Vec::len);
            if total > window.get_untracked() {
                window.update(|w| *w += WINDOW_STEP);
            } else if let Some(c) = app.conn.client() {
                window.update(|w| *w += timeline::PAGE_LIMIT as usize);
                timeline::load_older(c, tl.clone(), id.get_value());
            }
        }
    };
    let has_older = tl.has_older.clone();
    let loading_older = tl.loading_older.clone();
    let can_show_earlier = move || hidden() > 0 || has_older.get();

    let loaded = tl.loaded.clone();
    let rows = tl.rows.clone();
    let error = tl.error.clone();
    let empty_note = move || {
        (loaded.get() && rows.with(Vec::is_empty) && !running.get()).then(|| {
            view! { <div class="tl-empty t-label">"no messages yet · say what to do below"</div> }
        })
    };
    let loaded = tl.loaded.clone();
    let loading = move || {
        (!loaded.get()).then(|| {
            let text = if online.get() {
                "loading the conversation"
            } else {
                "connecting to the host"
            };
            view! {
                // Shaped like a conversation: a prompt on the right, a reply's lines on the left.
                <div class="tl-loading" aria-busy="true">
                    <span class="t-label m-shimmer-text">{text}</span>
                    <div class="tl-skel user"><div class="skel-bar sweep" style="width:46%"></div></div>
                    <div class="tl-skel">
                        <div class="skel-bar sweep" style="width:88%"></div>
                        <div class="skel-bar sweep" style="width:94%"></div>
                        <div class="skel-bar sweep" style="width:62%"></div>
                    </div>
                    <div class="tl-skel call"><div class="skel-bar sweep" style="width:38%"></div></div>
                    <div class="tl-skel">
                        <div class="skel-bar sweep" style="width:80%"></div>
                        <div class="skel-bar sweep" style="width:52%"></div>
                    </div>
                </div>
            }
        })
    };
    let rows = tl.rows.clone();
    let thinking = move || {
        (running.get() && online.get()).then(|| {
            let waiting = !perms.with(Vec::is_empty);
            let last = rows.with(|r| r.last().map(|x| x.entry.get()));
            let text = activity(last.as_ref(), waiting);
            view! {
                <div class="tl-thinking">
                    <StatusGlyph bucket=if waiting { Bucket::Needs } else { Bucket::Working } size=8.0 />
                    <span class=if waiting { "t-mono tl-waiting" } else { "t-mono m-shimmer-text" }>{text}</span>
                </div>
            }
        })
    };
    let loaded_for_state = tl.loaded.clone();
    let all_rows = {
        let rows = tl.rows.clone();
        Signal::derive(move || rows.with(|r| r.iter().map(|x| x.entry.get()).collect::<Vec<_>>()))
    };
    let phone = app.viewport.form_factor.get_untracked() == crate::theme::layout::FormFactor::Phone;
    let typing = RwSignal::new(false);
    Effect::new(move |_| {
        if typing.get() {
            mark_seen();
        }
    });
    // Stale while revalidate: cached rows show at once; a slim bar under the header says the
    // view is still catching up with the host and fades once it is in sync.
    let catching_up = {
        let (loaded, syncing) = (tl.loaded.clone(), tl.syncing.clone());
        Memo::new(move |_| loaded.get() && syncing.get() > 0)
    };
    let host_for_detail = host.clone();
    view! {
        <div class="chat" class:phone=phone>
            <ChatHead session=session on_back=on_back rows=all_rows />
            <div class="chat-sync" class:on=catching_up role="progressbar" aria-label="Updating the conversation" aria-hidden=move || (!catching_up.get()).to_string()></div>
            {move || match work.detail.get() {
                Some(sub) => view! {
                    <subwork::SubWorkDetail
                        host=host_for_detail.clone()
                        parent=id.get_value()
                        id=sub
                        work=work
                        provider=provider
                    />
                }
                .into_any(),
                None => ().into_any(),
            }}
            <div class="chat-main" class:hidden=move || work.detail.with(Option::is_some)>
                <subwork::SubWorkStrip work=work />
                <div class="chat-scroll-wrap">
                <div class="chat-scroll" node_ref=scroller on:scroll=on_scroll>
                    <div class="chat-body" on:click=lightbox::on_image_click>
                        <Show when=can_show_earlier.clone()>
                            <button class="tl-earlier t-mono" on:click={
                                let f = show_earlier.clone();
                                move |_| f()
                            }>
                                {
                                    let loading_older = loading_older.clone();
                                    move || if loading_older.get() { "Loading…".to_owned() } else { "Show earlier messages".to_owned() }
                                }
                            </button>
                        </Show>
                        {loading}
                        {move || error.get().map(|e| view! { <div class="tl-error t-mono">{format!("Could not load the conversation: {e}")}</div> })}
                        {empty_note}
                        <For
                            each=move || visible.get()
                            key=|r| r.uid
                            children=move |r| {
                                let uid = r.uid;
                                let streaming = Signal::derive(move || {
                                    running.get() && last_key.get() == Some(uid)
                                });
                                view! { <TimelineItem entry=r.entry provider=provider streaming=streaming uid=uid /> }
                            }
                        />
                        // Keyed on the request id, so a live agent update keeps a half-typed reply.
                        <For
                            each=move || perms.get()
                            key=|p| p.get("id").and_then(Value::as_str).unwrap_or_default().to_owned()
                            children=move |p| {
                                let mode = session.get_untracked().and_then(|s| {
                                    let cur = s.agent.raw.get("currentModeId")?.as_str()?.to_owned();
                                    s.agent.raw.get("availableModes")?.as_array()?.iter()
                                        .find(|m| m.get("id").and_then(Value::as_str) == Some(cur.as_str()))?
                                        .get("label")?.as_str().map(str::to_owned)
                                });
                                match mode {
                                    Some(m) => view! { <PermissionCard agent_id=id.get_value() p=p mode=m /> }.into_any(),
                                    None => view! { <PermissionCard agent_id=id.get_value() p=p /> }.into_any(),
                                }
                            }
                        />
                        {thinking}
                        <Show when=move || !running.get() && loaded_for_state.get()>
                            <session_state::SessionState session=session online=online rows=all_rows work=work />
                        </Show>
                    </div>
                </div>
                <ci_cards::FloatingCiCards cwd=Signal::derive(move || session.with(|s| s.as_ref().map(|s| s.agent.cwd.clone()))) />
                </div>
                <div class="chat-composer">
                    <Viewers agent_id=agent_id.clone() online=online typing=typing />
                    <ComposerNotices session=session />
                    <Composer
                        agent_id=agent_id.clone()
                        session=session
                        rows=all_rows
                        typing=typing
                        online=online
                        provider=provider
                        compact=phone
                    />
                </div>
            </div>
        </div>
    }
}

#[component]
fn ChatHead(
    session: Memo<Option<crate::state::Session>>,
    on_back: Option<Callback<()>>,
    rows: Signal<Vec<Entry>>,
) -> impl IntoView {
    // The whole first prompt line when the title is the daemon's cut-off prefix of it.
    let first_prompt = Memo::new(move |_| {
        rows.with(|r| {
            r.iter()
                .find(|e| e.kind() == "user_message")
                .map(|e| e.text().to_owned())
        })
    });
    let header = Memo::new(move |_| {
        let title = session
            .get()
            .map(|s| s.agent.title_or_untitled())
            .unwrap_or_else(|| "Session".into());
        session_state::header_title(&title, first_prompt.get().as_deref())
    });
    let app = crate::state::get();
    let crumb = move || {
        session.get().map(|s| {
            let branch = s
                .project
                .as_ref()
                .filter(|p| p.checkout.get("isGit").and_then(Value::as_bool) == Some(true))
                .and_then(|p| p.checkout.get("currentBranch").and_then(Value::as_str))
                .map(str::to_owned);
            [s.project.as_ref().map(|p| p.project_name.clone()), branch]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" / ")
        })
    };
    let parent = move || {
        let s = session.get()?;
        let pid = s
            .agent
            .raw
            .get("labels")
            .and_then(|l| l.get(PARENT_LABEL))
            .and_then(Value::as_str)?
            .to_owned();
        let host = app.active_host()?;
        let title = app.agents.get(&host, &pid)?.agent.title_or_untitled();
        Some(view! {
            <button class="chat-parent" on:click=move |_| app.ui.select(Some(pid.clone()))>
                <Icon ico=Ico::CornerLeftUp size=11.0 />
                <span>{format!("Subagent of {title}")}</span>
            </button>
        })
    };
    let bucket = Memo::new(move |_| {
        session
            .get()
            .map(|s| bucket_of(&s.agent))
            .unwrap_or(Bucket::Idle)
    });
    view! {
        <div class="chat-head">
            <div class="chat-crumbs">
                <span class="t-mono chat-crumb">{crumb}</span>
                {parent}
            </div>
            <div class="chat-title-row">
                {on_back.map(|b| view! {
                    <button class="icon-btn" aria-label="Back" on:click=move |_| b.run(())>
                        <Icon ico=Ico::ArrowLeft size=18.0 />
                    </button>
                })}
                {move || {
                    // Rebuilt only when the text changes, so the reveal plays once per title.
                    let full = header.get();
                    let tip = full.clone();
                    view! { <span class="t-display chat-title chat-title-reveal" title=tip>{full}</span> }
                }}
                <devserver::DevServerChip session=session />
                <session_menu::SessionMenu session=session rows=rows />
            </div>
            <div class="chat-sub">
                <StatusGlyph bucket=bucket size=7.0 />
                <span class=move || format!("chat-bucket b-{}", bucket.get().id())>{move || bucket_text(bucket.get())}</span>
                <span class="faint">"·"</span>
                <span class="chat-sub-t">{move || session.get().map(|s| provider_label(&s.agent.provider))}</span>
                {move || session.get().map(|s| s.agent.model_label()).filter(|m| m != "default").map(|m| view! {
                    <span class="faint">"·"</span>
                    <span class="chat-sub-t">{m}</span>
                })}
            </div>
        </div>
    }
}

#[cfg(test)]
mod scroll_lock_tests {
    use super::anchor_drift;

    #[test]
    fn drift_compensates_growth_above() {
        // A row above grew by 40px: the anchor sits 40px lower, scroll down by 40.
        assert_eq!(anchor_drift(-12.0, 28.0), 40);
        assert_eq!(anchor_drift(10.0, 4.4), -6);
        assert_eq!(anchor_drift(5.0, 5.2), 0);
    }
}
