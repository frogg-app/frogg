//! A ticket's chat (and the Chat drawer's): messages with Markdown and `#N` links, one activity
//! pill per agent turn above the reply it produced, status lines, Lead action cards, the typing
//! dots with the live step, the review bar, and the composer with attachments and `#`
//! autocomplete.

use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;

use super::ticket::open_agent;
use super::{Ago, Img};
use crate::components::{Ico, Icon};
use crate::i18n::{t, t_with};
use crate::state::feedback_loop::{
    self as fl, store, Attachment, Message, Pending, TurnView, LEAD, MAX_BYTES, MAX_FILES, MAX_TEXT,
};

const REF_HOST: &str = "https://fl.ref/";

/// Markdown with `#N` / `#CODE-N` references as ticket links.
#[component]
pub fn Md(#[prop(into)] text: String) -> impl IntoView {
    let f = store();
    let linked = Memo::new(move |_| {
        let known = |c: Option<&str>, n: &str| f.find_ref(c, n);
        let mut out = String::new();
        let mut fence = false;
        for line in text.split_inclusive('\n') {
            if line.trim_start().starts_with("```") {
                fence = !fence;
            }
            if fence || line.trim_start().starts_with("```") {
                out.push_str(line);
                continue;
            }
            // Leave inline code alone: only odd segments between backticks are code.
            for (i, seg) in line.split('`').enumerate() {
                if i > 0 {
                    out.push('`');
                }
                if i % 2 == 1 {
                    out.push_str(seg);
                    continue;
                }
                for (txt, id) in fl::split_refs(seg, &known) {
                    match id {
                        Some(id) => out.push_str(&format!("[{txt}]({REF_HOST}{id})")),
                        None => out.push_str(&txt),
                    }
                }
            }
        }
        out
    });
    let on_link = Callback::new(move |href: String| {
        if let Some(id) = href.strip_prefix(REF_HOST) {
            f.open_ticket(id);
        } else {
            crate::native::open_external(&href);
        }
    });
    let image_src = Callback::new(move |src: String| f.image(&src));
    view! {
        <div class="fl-md">
            <frogg_render::markdown::Markdown text=Signal::derive(move || linked.get()) on_link=on_link image_src=image_src />
        </div>
    }
}

/// Attachments in a message: images open the lightbox, files download.
#[component]
pub fn Atts(#[prop(into)] item: String, atts: Vec<Attachment>) -> impl IntoView {
    let f = store();
    let imgs: Vec<(String, String)> = atts
        .iter()
        .filter(|a| a.is_image())
        .map(|a| (src_of(a), a.name.clone()))
        .collect();
    (!atts.is_empty()).then(|| {
        view! {
            <div class="fl-atts-in">
                {atts.into_iter().map(|a| {
                    let src = src_of(&a);
                    if a.is_image() {
                        let imgs = imgs.clone();
                        let item = item.clone();
                        let k = imgs.iter().position(|x| x.0 == src).unwrap_or(0);
                        view! {
                            <button type="button" class="fl-attimg" title=a.name.clone()
                                on:click=move |_| f.open_images(&item, imgs.clone(), k)>
                                <Img src=src alt=a.name.clone() />
                            </button>
                        }.into_any()
                    } else {
                        let name = a.name.clone();
                        view! {
                            <button type="button" class="fl-attf" on:click=move |_| download(&src, &name)>
                                <span class="ic"><Icon ico=Ico::Download size=12.0 /></span>
                                <span class="nm">{a.name.clone()}</span>
                                <span class="sz">{fl::fsize(a.size)}</span>
                            </button>
                        }.into_any()
                    }
                }).collect_view()}
            </div>
        }
    })
}

fn src_of(a: &Attachment) -> String {
    if a.url.starts_with("blob:") || a.url.starts_with("http") || a.url.starts_with("data:") {
        a.url.clone()
    } else if let Some(p) = a.path.clone().filter(|p| p.starts_with('/')) {
        p
    } else {
        a.url.trim_start_matches('/').to_owned()
    }
}

/// Saves a site file or URL through the daemon read.
fn download(src: &str, name: &str) {
    let f = store();
    if src.starts_with("http") {
        crate::native::open_external(src);
        return;
    }
    let (src, name) = (src.to_owned(), name.to_owned());
    let Some(c) = crate::state::get().conn.client() else {
        return;
    };
    spawn_local(async move {
        let rel = fl::site_rel(&src);
        let (cwd, path) = if rel.starts_with('/') {
            ("/".to_owned(), rel)
        } else {
            (f.site_dir(), rel)
        };
        match c.read_file(&cwd, &path, Some(MAX_BYTES)).await {
            Ok(r) => {
                let url = fl::blob_url(&r.bytes, &r.mime);
                if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
                    if let Ok(a) = doc.create_element("a") {
                        let _ = a.set_attribute("href", &url);
                        let _ = a.set_attribute("download", &name);
                        if let Ok(a) = a.dyn_into::<web_sys::HtmlElement>() {
                            a.click();
                        }
                    }
                }
            }
            Err(e) => f.toast(format!("Could not download {name}: {e}"), false),
        }
    });
}

fn is_mine(m: &Message) -> bool {
    m.pending || (m.origin() == "user" && m.author_id.as_deref().unwrap_or(m.author()) != "unknown")
}

fn my_name(m: &Message) -> String {
    let a = m.author();
    if !a.is_empty() && !["reviewer", "unknown", "you"].contains(&a.to_lowercase().as_str()) {
        a.split('@').next().unwrap_or(a).to_owned()
    } else {
        t("fl.you").to_owned()
    }
}

fn state_class(status: &str) -> &'static str {
    match status {
        "moved" | "in-review" => "f-in-review",
        "addressed" => "f-addressed",
        "failed" => "f-failed",
        "in-progress" | "changes" => "f-in-progress",
        "waiting" => "f-waiting",
        _ => "f-new",
    }
}

/// Pipeline wording (fl-deploy) in plain words.
fn pipe_text(t: &str) -> String {
    let mut s = t.trim_start_matches("#lead:").trim().to_owned();
    if let Some(rest) = s.strip_prefix('#') {
        if let Some((n, tail)) = rest.split_once(": ") {
            if n.chars().all(|c| c.is_ascii_digit()) {
                s = format!("#{n} · {tail}");
            }
        }
    }
    if s.starts_with("fl-deploy validation failed for ") {
        let c = s["fl-deploy validation failed for ".len()..]
            .split(' ')
            .next()
            .unwrap_or_default()
            .to_owned();
        return format!("Deploy of {c} failed checks, live page unchanged");
    }
    if s.starts_with("fl-deploy rolled back ") {
        let c = s["fl-deploy rolled back ".len()..]
            .split(' ')
            .next()
            .unwrap_or_default()
            .to_owned();
        return format!("Deploy of {c} rolled back, live page restored");
    }
    if let Some(rest) = s.strip_prefix("deployed ") {
        if rest.contains("to the live Feedback Loop page") {
            let c = rest.split(' ').next().unwrap_or_default();
            return format!("Deployed {c} to the live page");
        }
    }
    s
}

/// A status line chip; long ones expand on click.
#[component]
fn Sys(
    #[prop(into)] class: String,
    text: String,
    at: String,
    agent: Option<String>,
) -> impl IntoView {
    let exp = RwSignal::new(false);
    let long = text.chars().count() > 60;
    let title = text.clone();
    view! {
        <div class=format!("fl-sysc {class}") class:long=long class:exp=move || exp.get() title=title
            on:click=move |_| if long { exp.update(|e| *e = !*e) }>
            <span class="tx">{text}</span>
            {agent.map(|a| {
                let short: String = a.chars().take(8).collect();
                view! { <button class="fl-alink" on:click=move |e| { e.stop_propagation(); open_agent(&a) }><code>{short}</code></button> }
            })}
            <span class="tm"><Ago at=at /></span>
        </div>
    }
}

/// One message: bubble, status line, pipeline notice or action card.
#[component]
pub fn MsgView(#[prop(into)] item: String, m: Message, prev: Option<Message>) -> impl IntoView {
    let f = store();
    if let Some(a) = m.action.clone() {
        let name = m.agent_name();
        let proposed = a.state == "proposed";
        let busy = RwSignal::new(false);
        let (id1, id2) = (a.id.clone(), a.id.clone());
        return view! {
            <div class="fl-mrow">
                <span class="fl-av fl-av-a" title=name.clone()>{fl::initials(&name)}</span>
                <div class=format!("fl-acard s-{}", a.state)>
                    <div class="acth"><span class="ak">{t("fl.action")}</span><b>{a.title.clone()}</b></div>
                    {a.details.clone().map(|d| view! { <div class="acd"><Md text=d /></div> })}
                    {(!a.items.is_empty()).then(|| view! {
                        <div class="aci">{a.items.iter().map(|i| {
                            let i = i.clone();
                            let label = format!("#{i} ");
                            view! { <button class="fl-tref" on:click=move |_| f.open_ticket(&i)>{label}</button> }
                        }).collect_view()}</div>
                    })}
                    {if proposed {
                        view! {
                            <div class="acb">
                                <button class="fl-btn fl-warn" disabled=move || busy.get() on:click=move |_| { busy.set(true); f.decide(&id1, true) }>{t("fl.confirm")}</button>
                                <button class="fl-btn fl-secondary" disabled=move || busy.get() on:click=move |_| { busy.set(true); f.decide(&id2, false) }>{t("fl.cancel")}</button>
                            </div>
                        }.into_any()
                    } else {
                        let done = if a.state == "confirmed" { format!("✓ {}", t("fl.confirmed")) } else { format!("✕ {}", t("fl.cancelled")) };
                        let by = a.decided_by.clone().map(|b| format!(" by {b} ")).unwrap_or_else(|| " ".into());
                        view! { <div class="acs">{done}{by}{a.decided_at.clone().map(|d| view! { <Ago at=d /> })}</div> }.into_any()
                    }}
                </div>
            </div>
        }
        .into_any();
    }
    if m.is_pipeline() {
        let tx = pipe_text(&m.text);
        let l = tx.to_lowercase();
        let c = if l.contains("fail") || l.contains("rolled back") || l.contains("refused") {
            "f-failed"
        } else if l.starts_with("deployed") || l.ends_with("is live") || l.ends_with("is live.") {
            "f-addressed"
        } else {
            "f-new"
        };
        return view! { <Sys class=c text=tx at=m.at.clone() agent=None /> }.into_any();
    }
    if let Some(d) = &m.decision {
        let c = if d["state"].as_str() == Some("confirmed") {
            "f-addressed"
        } else {
            "f-failed"
        };
        return view! { <Sys class=c text=m.text.clone() at=m.at.clone() agent=None /> }.into_any();
    }
    if m.is_status() {
        let st = m.status.clone().unwrap_or_default();
        let text = if st == "waiting" && m.text == "Waiting on reviewer" {
            t("fl.waiting_on_you_long").to_owned()
        } else {
            m.text.clone()
        };
        let agent = text
            .contains("agent ")
            .then(|| m.agent_id.clone())
            .flatten();
        return view! { <Sys class=state_class(&st) text=text at=m.at.clone() agent=agent /> }
            .into_any();
    }
    let mine = is_mine(&m);
    let cont = prev.as_ref().is_some_and(|p| {
        !p.is_status()
            && p.action.is_none()
            && p.decision.is_none()
            && is_mine(p) == mine
            && (mine || p.agent_name() == m.agent_name())
            && match (fl::parse_ms(&m.at), fl::parse_ms(&p.at)) {
                (Some(a), Some(b)) => a - b < 5.0 * 60_000.0,
                _ => false,
            }
    });
    let at = if m.pending {
        view! { <span class="fl-at"><span class="fl-spin"></span>{t("fl.sending")}</span> }
            .into_any()
    } else if m.role == "reviewer" && m.forwarded == Some(false) {
        view! {
            <span class="fl-at">
                <span class="fl-qbadge" title=move || t("fl.queued_title")><span class="fl-spin"></span>{t("fl.queued")}</span>
                <Ago at=m.at.clone() />
            </span>
        }
        .into_any()
    } else {
        view! { <span class="fl-at"><Ago at=m.at.clone() /></span> }.into_any()
    };
    let body = (!m.text.is_empty()).then(|| view! { <Md text=m.text.clone() /> });
    let atts = view! { <Atts item=item.clone() atts=m.attachments.clone() /> };
    if mine {
        let me = my_name(&m);
        return view! {
            <div class="fl-mrow rev" class:cont=cont>
                <div class="fl-bub rev" class:pending=m.pending>
                    <span class="who">{me.clone()}</span>{body}{atts}{at}
                </div>
                <span class="fl-av me" title=me.clone()>{fl::initials(&me)}</span>
            </div>
        }
        .into_any();
    }
    let usr = m.origin() == "user";
    let name = if usr && m.author() == "unknown" {
        t("fl.unknown_sender").to_owned()
    } else {
        m.agent_name()
    };
    let badge = (!usr).then(|| {
        let b = if m.origin() == "integration" {
            m.via.clone().unwrap_or_else(|| "integration".into())
        } else {
            "agent".into()
        };
        view! { <span class="obadge">{b}</span> }
    });
    let agent = (!usr).then(|| m.agent_id.clone()).flatten();
    let open = agent.clone().map(|a| view! {
        <button class="oopen" on:click=move |_| open_agent(&a)>{format!("{} ↗", t("fl.open_in_frogg"))}</button>
    });
    let relay = m.on_behalf_of.clone().map(|o| {
        let who = if o == "unknown" {
            "an unknown user".to_owned()
        } else {
            o
        };
        let via = m
            .via
            .clone()
            .filter(|v| v != "api")
            .map(|v| format!(" via {v}"))
            .unwrap_or_default();
        view! { <span class="relay">{format!("sent by {name} for {who}{via}")}</span> }
    });
    let av_click = agent.clone();
    view! {
        <div class="fl-mrow" class:cont=cont>
            <span class="fl-av" class:u=usr class:link=av_click.is_some() title=name.clone()
                on:click=move |_| if let Some(a) = &av_click { open_agent(a) }>{fl::initials(&name)}</span>
            <div class="fl-bub" class:usr=usr class:agt=!usr>
                <span class="who">{name.clone()}{badge}{open}</span>{relay}{body}{atts}{at}
            </div>
        </div>
    }
    .into_any()
}

/// One agent turn: collapsed pill, expands to its tool steps.
#[component]
fn ActBlock(turn: TurnView) -> impl IntoView {
    let f = store();
    let key = turn.key.clone();
    let k2 = key.clone();
    let open = Memo::new(move |_| f.act_open.with(|s| s.contains(&k2)));
    let live = turn.live;
    let sum = fl::turn_summary(&turn.turn);
    let start = turn.start.clone();
    let end = turn.end.clone();
    let legacy = turn.legacy;
    let steps: Vec<_> = turn
        .lines
        .iter()
        .filter(|l| l.kind == "tool")
        .cloned()
        .collect();
    view! {
        <div class="fl-actblk" class:open=move || open.get() class:alive=live>
            <button type="button" class="fl-ahead" aria-expanded=move || open.get().to_string() on:click=move |_| {
                f.act_open.update(|s| { if !s.remove(&key) { s.insert(key.clone()); } });
            }>
                <span class="tri">"▸"</span>
                {live.then(|| view! { <span class="fl-adot"></span> })}
                <span class="asum">{move || {
                    f.tick.get();
                    let dur = match (&start, legacy) {
                        (Some(s), false) => {
                            let e = end.clone().filter(|e| !e.is_empty()).and_then(|e| fl::parse_ms(&e)).unwrap_or_else(fl::now_ms);
                            fl::parse_ms(s).map(|s| format!(" · {}", fl::span(((e - s) / 1000.0) as i64))).unwrap_or_default()
                        }
                        _ => String::new(),
                    };
                    format!("{sum}{dur}")
                }}</span>
            </button>
            <Show when=move || open.get()>
                <ol class="fl-atl">
                    {if steps.is_empty() {
                        view! { <li class="k-say"><span class="at2">{t("fl.no_tool_steps")}</span></li> }.into_any()
                    } else {
                        steps.iter().map(|l| view! {
                            <li class="k-tool fl-stin" class:bad=l.status.as_deref() == Some("failed")>
                                <span class="ai">"›"</span>
                                <span class="at2">{l.text.clone()}</span>
                                <span class="tm">{l.at.clone().map(|a| view! { <Ago at=a /> })}</span>
                            </li>
                        }).collect_view().into_any()
                    }}
                </ol>
            </Show>
        </div>
    }
}

/// Messages with each turn's pill above the first agent reply after the turn began.
fn thread_rows(item: &str, msgs: &[Message], turns: Vec<TurnView>) -> Vec<AnyView> {
    let mut pre: Vec<Vec<TurnView>> = vec![Vec::new(); msgs.len()];
    let mut used = vec![false; msgs.len()];
    let mut tail = Vec::new();
    for tv in turns {
        let s = tv
            .start
            .as_deref()
            .and_then(fl::parse_ms)
            .map(|s| s - 1500.0);
        let k = s.and_then(|s| {
            msgs.iter().enumerate().position(|(i, m)| {
                m.role == "agent"
                    && !m.is_status()
                    && !used[i]
                    && fl::parse_ms(&m.at).is_some_and(|a| a >= s)
            })
        });
        match k {
            Some(k) if !tv.legacy => {
                used[k] = true;
                pre[k].push(tv);
            }
            _ => tail.push(tv),
        }
    }
    let mut out = Vec::new();
    for (i, m) in msgs.iter().enumerate() {
        for tv in pre[i].drain(..) {
            out.push(view! { <ActBlock turn=tv /> }.into_any());
        }
        let prev = i.checked_sub(1).map(|p| msgs[p].clone());
        out.push(view! { <MsgView item=item.to_owned() m=m.clone() prev=prev /> }.into_any());
    }
    for tv in tail {
        out.push(view! { <ActBlock turn=tv /> }.into_any());
    }
    out
}

/// Busy / waiting / unanswered for an item's chat (reactive).
#[derive(Clone, PartialEq)]
struct Live {
    busy: bool,
    wait: bool,
    unans: bool,
    /// Header pill: (class suffix, label key).
    pill: Option<(String, &'static str)>,
    line: String,
    since: Option<String>,
}

fn live_of(item: &str) -> Live {
    let f = store();
    let threads = f.threads_of(item);
    let is_lead = item == LEAD;
    let act = f.activity.with(|m| m.get(item).cloned());
    let aid = f.active_agent(item);
    let idle = act
        .as_ref()
        .is_some_and(|a| a.turns.is_some() && aid.is_some() && a.agent_id == aid && !a.live);
    let busy = threads.iter().any(|x| x.state == "in-progress") && !idle;
    let wait = threads
        .iter()
        .any(|x| matches!(x.state.as_str(), "new" | "queued" | "sending"))
        || f.sending
            .with(|m| m.get(item).is_some_and(|l| !l.is_empty()));
    let real: Vec<Message> = f
        .chat_of(item)
        .into_iter()
        .filter(|m| !m.is_status())
        .collect();
    let lr = real.last().cloned();
    let lf = threads.last().cloned();
    let unans = lr.as_ref().is_some_and(|m| m.role == "reviewer")
        && lf
            .as_ref()
            .is_some_and(|x| !matches!(x.state.as_str(), "addressed" | "failed" | "note"));
    let pill = lf.as_ref().map(|last| {
        if is_lead {
            let on = busy || wait || unans;
            (
                if on { "f-in-progress" } else { "f-queued" }.to_owned(),
                if on { "fl.working" } else { "fl.idle" },
            )
        } else {
            let mut st = if idle && last.state == "in-progress" {
                "waiting".to_owned()
            } else {
                last.state.clone()
            };
            if unans && (st == "waiting" || st == "in-review") {
                st = "in-progress".into();
            }
            (format!("f-{st}"), fl::thread_state_key(&st))
        }
    });
    let ack = lf.as_ref().and_then(|x| x.ack.clone()).filter(|a| {
        match (
            fl::parse_ms(&a.at),
            lr.as_ref().and_then(|m| fl::parse_ms(&m.at)),
        ) {
            (Some(x), Some(y)) => x >= y - 2000.0,
            _ => false,
        }
    });
    let step = act
        .as_ref()
        .filter(|a| a.live)
        .and_then(|a| a.current.clone());
    let who = real
        .iter()
        .rev()
        .find(|m| m.role == "agent")
        .map(|m| m.agent_name())
        .unwrap_or_else(|| "Agent".into());
    let line = match &ack {
        Some(a)
            if ["Still", "No reply", "Stalled", "Received; queued"]
                .iter()
                .any(|p| a.text.starts_with(p)) =>
        {
            a.text.clone()
        }
        _ if busy => match &step {
            Some(s) => format!("{who} is working: {s}"),
            None => format!("{who} is working…"),
        },
        Some(a) => a.text.clone(),
        None if wait => t("fl.received_waiting").to_owned(),
        None => t("fl.received").to_owned(),
    };
    Live {
        busy,
        wait,
        unans,
        pill,
        line,
        since: unans.then(|| lr.map(|m| m.at)).flatten(),
    }
}

/// The chat box for an item (or the Chat drawer when `item == "lead"`).
#[component]
pub fn Thread(#[prop(into)] item: String, #[prop(optional)] lead: bool) -> impl IntoView {
    let f = store();
    let scroller = NodeRef::<html::Div>::new();
    let pinned = RwSignal::new(true);
    let it = item.clone();
    let msgs = Memo::new(move |_| {
        let mut m = f.chat_of(&it);
        if lead {
            m.retain(|x| !x.is_status());
        }
        m
    });
    let it = item.clone();
    let turns = Memo::new(move |_| {
        f.activity
            .with(|a| a.get(&it).map(|x| x.turns(&it)).unwrap_or_default())
    });
    let it = item.clone();
    let live = Memo::new(move |_| live_of(&it));
    let it = item.clone();
    let agent = Memo::new(move |_| f.active_agent(&it));
    // Stay pinned to the newest message unless the reader scrolled up.
    Effect::new(move |_| {
        msgs.track();
        turns.track();
        f.act_open.track();
        if pinned.get_untracked() {
            request_animation_frame(move || {
                if let Some(el) = scroller.get_untracked() {
                    el.set_scroll_top(el.scroll_height());
                }
            });
        }
    });
    let on_scroll = move |_| {
        if let Some(el) = scroller.get_untracked() {
            pinned.set(el.scroll_height() - el.scroll_top() - el.client_height() < 80);
        }
    };
    let it = item.clone();
    let rows = move || {
        let m = msgs.get();
        let tv = turns.get();
        if m.is_empty() && tv.is_empty() {
            let msg = if lead {
                t("fl.lead_empty")
            } else {
                t("fl.thread_empty")
            };
            return view! { <div class="fl-emptyc">{msg}</div> }.into_any();
        }
        thread_rows(&it, &m, tv).into_any()
    };
    let it = item.clone();
    let review = Memo::new(move |_| !lead && f.item(&it).is_some_and(|i| f.in_review(&i)));
    let it_ap = item.clone();
    let drop_on = RwSignal::new(false);
    let it_drop = item.clone();
    view! {
        <div class="fl-fb" class:drop=move || drop_on.get()
            on:dragover=move |e: web_sys::DragEvent| {
                let files = e.data_transfer().is_some_and(|d| d.types().includes(&"Files".into(), 0));
                if files { e.prevent_default(); drop_on.set(true); }
            }
            on:dragleave=move |_| drop_on.set(false)
            on:drop=move |e: web_sys::DragEvent| {
                e.prevent_default();
                drop_on.set(false);
                let files = crate::views::chat::composer::transfer_files(e.as_ref(), "dataTransfer");
                add_files(it_drop.clone(), files);
            }
        >
            <div class="fl-fbtop">
                {if lead {
                    view! {
                        <div class="fl-lt"><h3>{t("fl.chat")}</h3><span>{t("fl.chat_sub")}</span></div>
                    }.into_any()
                } else {
                    view! { <h3>{t("fl.chat")}</h3> }.into_any()
                }}
                {move || agent.get().map(|a| view! {
                    <button class="fl-btn fl-ghost fl-sm fl-open" on:click=move |_| open_agent(&a)>{format!("{} ↗", t("fl.open_in_frogg"))}</button>
                })}
                {move || live.get().pill.map(|(c, k)| {
                    let title = (c == "f-waiting").then(|| t("fl.waiting_on_you_long"));
                    view! { <span class=format!("fl-pill {c}") title=title>{t(k)}</span> }
                })}
                {lead.then(|| view! {
                    <button type="button" class="fl-btn fl-icon fl-lclose" aria-label="Close Chat" title="Close (Esc)" on:click=move |_| f.set_lead(false)>
                        <Icon ico=Ico::X size=14.0 />
                    </button>
                })}
            </div>
            <div class="fl-thread" node_ref=scroller on:scroll=on_scroll>{rows}</div>
            {move || {
                let l = live.get();
                (l.busy || l.wait || l.unans).then(|| {
                    let since = l.since.clone();
                    view! {
                        <div class="fl-typing" class:stall=move || {
                            f.tick.get();
                            since.as_deref().and_then(fl::parse_ms).is_some_and(|s| fl::now_ms() - s >= 60_000.0)
                        }>
                            <span class="fl-dots"><i></i><i></i><i></i></span>
                            <span class="lbl">{l.line.clone()}{move || {
                                f.tick.get();
                                l.since.as_deref().and_then(fl::parse_ms).map(|s| {
                                    let ms = fl::now_ms() - s;
                                    let e = if ms < 60_000.0 {
                                        format!("{}s", (ms / 1000.0).round().max(0.0) as i64)
                                    } else {
                                        format!("{}m {:02}s", (ms / 60_000.0) as i64, ((ms / 1000.0).round() as i64) % 60)
                                    };
                                    let stall = ms >= 60_000.0 && !l.line.contains("Still") && !l.line.contains("Stalled") && !l.line.contains("No reply");
                                    view! {
                                        " " <span class="el">{format!("· {e}")}</span>
                                        {stall.then(|| view! { " " <span class="el">{t("fl.still_working")}</span> })}
                                    }
                                })
                            }}</span>
                        </div>
                    }
                })
            }}
            <Show when=move || review.get()>
                <div class="fl-revbar">
                    <span>{t("fl.in_review_bar")}</span>
                    <button class="fl-btn fl-success fl-sm" on:click={let i = it_ap.clone(); move |_| f.approve(&i)}>{format!("✓ {}", t("fl.approve"))}</button>
                </div>
            </Show>
            <Composer item=item.clone() lead=lead />
        </div>
    }
}

fn add_files(item: String, files: Vec<web_sys::File>) {
    if files.is_empty() {
        return;
    }
    spawn_local(async move {
        let picked = crate::views::chat::composer::read_files(files).await;
        add_picked(&item, picked);
    });
}

fn add_picked(item: &str, picked: Vec<crate::native::PickedFile>) {
    let f = store();
    let mut err = None;
    f.pending.update(|m| {
        let list = m.entry(item.to_owned()).or_default();
        for p in picked {
            if list.len() >= MAX_FILES {
                err = Some(t_with("fl.max_files", &[("n", &MAX_FILES.to_string())]));
                break;
            }
            if p.size > MAX_BYTES {
                err = Some(t_with("fl.too_big", &[("name", &p.name)]));
                continue;
            }
            let blob = p
                .mime
                .starts_with("image/")
                .then(|| fl::blob_url(&p.bytes, &p.mime));
            list.push(Pending {
                name: p.name,
                mime: p.mime,
                size: p.size,
                bytes: std::sync::Arc::new(p.bytes),
                blob,
            });
        }
    });
    if let Some(e) = err {
        f.toast(e, false);
    }
}

/// `#` autocomplete: the token being typed at the caret, if it is a ref.
fn ref_token(text: &str, caret: usize) -> Option<(usize, String)> {
    let before: String = text.chars().take(caret).collect();
    let start = before.rfind('#')?;
    let tok = &before[start + 1..];
    if tok.chars().any(|c| c.is_whitespace()) || tok.len() > 24 {
        return None;
    }
    let ok_prev = start == 0
        || before[..start]
            .chars()
            .last()
            .is_some_and(|c| c.is_whitespace() || c == '(');
    ok_prev.then(|| (before[..start].chars().count(), tok.to_lowercase()))
}

#[component]
fn Composer(item: String, lead: bool) -> impl IntoView {
    let f = store();
    let text = RwSignal::new(String::new());
    let err = RwSignal::new(None::<String>);
    let ta = NodeRef::<html::Textarea>::new();
    let ac = RwSignal::new(None::<(usize, String)>);
    let ac_i = RwSignal::new(0usize);
    let matches = Memo::new(move |_| {
        let Some((_, q)) = ac.get() else {
            return Vec::new();
        };
        f.items.with(|l| {
            l.iter()
                .filter(|x| {
                    q.is_empty()
                        || x.id.starts_with(&q)
                        || x.reference().to_lowercase().starts_with(&q)
                        || x.title.to_lowercase().contains(&q)
                })
                .take(8)
                .map(|x| (x.id.clone(), x.reference(), x.title.clone()))
                .collect::<Vec<_>>()
        })
    });
    let grow = move || {
        if let Some(el) = ta.get_untracked() {
            let st: &web_sys::HtmlElement = el.as_ref();
            let _ = st.style().set_property("height", "auto");
            let h = (el.scroll_height() + 2).min(160);
            let _ = st.style().set_property("height", &format!("{h}px"));
        }
    };
    let pick_ref = move |id: String, code: String| {
        let Some((start, q)) = ac.get_untracked() else {
            return;
        };
        let cur = text.get_untracked();
        let chars: Vec<char> = cur.chars().collect();
        let end = (start + 1 + q.chars().count()).min(chars.len());
        let label = if code.contains('-') { code } else { id };
        let next: String = chars[..start].iter().collect::<String>()
            + &format!("#{label} ")
            + &chars[end..].iter().collect::<String>();
        text.set(next);
        ac.set(None);
        if let Some(el) = ta.get_untracked() {
            let _ = el.focus();
        }
    };
    let busy = RwSignal::new(false);
    let it_send = item.clone();
    let submit = move || {
        let body = text.get_untracked().trim().to_owned();
        let files = f
            .pending
            .with_untracked(|m| m.get(&it_send).cloned().unwrap_or_default());
        if body.is_empty() && files.is_empty() {
            return;
        }
        if body.chars().count() > MAX_TEXT {
            err.set(Some(t_with("fl.too_long", &[("n", &MAX_TEXT.to_string())])));
            return;
        }
        err.set(None);
        text.set(String::new());
        f.pending.update(|m| {
            m.remove(&it_send);
        });
        if let Some(el) = ta.get_untracked() {
            let st: &web_sys::HtmlElement = el.as_ref();
            let _ = st.style().remove_property("height");
        }
        let item = it_send.clone();
        busy.set(true);
        spawn_local(async move {
            if let Err(e) = f.send(item.clone(), body.clone(), files.clone()).await {
                text.set(body);
                f.pending.update(|m| {
                    m.insert(item, files);
                });
                err.set(Some(e));
            }
            busy.set(false);
        });
    };
    let submit2 = submit.clone();
    let it_pick = item.clone();
    let it_paste = item.clone();
    let it_chips = item.clone();
    let placeholder = if lead {
        t("fl.lead_placeholder")
    } else {
        t("fl.thread_placeholder")
    };
    view! {
        <div class="fl-fberr" role="status">{move || err.get()}</div>
        {move || {
            let list = f.pending.with(|m| m.get(&it_chips).cloned().unwrap_or_default());
            (!list.is_empty()).then(|| {
                let it = it_chips.clone();
                view! {
                    <div class="fl-atts">
                        {list.into_iter().enumerate().map(|(i, a)| {
                            let it = it.clone();
                            view! {
                                <span class="fl-pch">
                                    {match a.blob.clone() {
                                        Some(b) => view! { <img src=b alt="" /> }.into_any(),
                                        None => view! { <span class="ic"><Icon ico=Ico::FileText size=14.0 /></span> }.into_any(),
                                    }}
                                    <span class="nm">{a.name.clone()}</span>
                                    <span class="sz">{fl::fsize(a.size)}</span>
                                    <button type="button" class="rm" aria-label=format!("Remove {}", a.name) on:click=move |_| {
                                        f.pending.update(|m| if let Some(l) = m.get_mut(&it) {
                                            if i < l.len() {
                                                let x = l.remove(i);
                                                if let Some(b) = x.blob { let _ = web_sys::Url::revoke_object_url(b.as_str()); }
                                            }
                                        });
                                    }><Icon ico=Ico::X size=11.0 /></button>
                                </span>
                            }
                        }).collect_view()}
                    </div>
                }
            })
        }}
        <form class="fl-fbf" novalidate on:submit=move |e| { e.prevent_default(); submit() }>
            <button type="button" class="fl-btn fl-icon fl-clip" aria-label="Attach files" title=move || t("fl.attach_title") on:click=move |_| {
                let item = it_pick.clone();
                spawn_local(async move {
                    if let Ok(files) = crate::native::pick_files(true).await {
                        add_picked(&item, files);
                    }
                });
            }><Icon ico=Ico::Paperclip size=17.0 /></button>
            <textarea
                class="fl-input"
                node_ref=ta
                rows="1"
                maxlength=MAX_TEXT.to_string()
                placeholder=placeholder
                aria-label="Message"
                prop:value=move || text.get()
                on:input=move |e| {
                    let v = event_target_value(&e);
                    let caret = ta.get_untracked().and_then(|t| t.selection_start().ok().flatten()).unwrap_or(v.len() as u32) as usize;
                    ac.set(ref_token(&v, caret));
                    ac_i.set(0);
                    text.set(v);
                    grow();
                }
                on:paste=move |e: leptos::ev::ClipboardEvent| {
                    let files = crate::views::chat::composer::paste_pictures(&e);
                    if !files.is_empty() {
                        e.prevent_default();
                        add_files(it_paste.clone(), files);
                    }
                }
                on:keydown=move |e: web_sys::KeyboardEvent| {
                    let list = matches.get_untracked();
                    if ac.get_untracked().is_some() && !list.is_empty() {
                        match e.key().as_str() {
                            "ArrowDown" => { e.prevent_default(); ac_i.update(|i| *i = (*i + 1) % list.len()); return; }
                            "ArrowUp" => { e.prevent_default(); ac_i.update(|i| *i = (*i + list.len() - 1) % list.len()); return; }
                            "Enter" | "Tab" => {
                                e.prevent_default();
                                let (id, code, _) = list[ac_i.get_untracked().min(list.len() - 1)].clone();
                                pick_ref(id, code);
                                return;
                            }
                            "Escape" => { e.prevent_default(); e.stop_propagation(); ac.set(None); return; }
                            _ => {}
                        }
                    }
                    if e.key() == "Enter" && !e.shift_key() && !e.is_composing() {
                        e.prevent_default();
                        submit2();
                    }
                }
                on:blur=move |_| set_timeout(move || ac.set(None), std::time::Duration::from_millis(150))
            ></textarea>
            <button class="fl-btn fl-primary fl-icon fl-send" type="submit" aria-label="Send" disabled=move || busy.get() && text.get().is_empty()>
                <Icon ico=Ico::ArrowUp size=16.0 />
            </button>
            {move || {
                let list = matches.get();
                (ac.get().is_some() && !list.is_empty()).then(|| view! {
                    <div class="fl-refac" role="listbox">
                        {list.into_iter().enumerate().map(|(i, (id, code, title))| {
                            let (id2, code2) = (id.clone(), code.clone());
                            view! {
                                <div class="rao" class:on=move || ac_i.get() == i role="option"
                                    on:mousedown=move |e| { e.prevent_default(); pick_ref(id2.clone(), code2.clone()) }>
                                    <b>{format!("#{code}")}</b><span>{title}</span>
                                </div>
                            }
                        }).collect_view()}
                    </div>
                })
            }}
        </form>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ref_token_at_caret() {
        assert_eq!(ref_token("see #12", 7), Some((4, "12".into())));
        assert_eq!(ref_token("#", 1), Some((0, String::new())));
        assert_eq!(ref_token("a#1", 3), None);
        assert_eq!(ref_token("#1 done", 7), None);
    }

    #[test]
    fn pipeline_wording() {
        assert_eq!(
            pipe_text("fl-deploy validation failed for abc123 (smoke); live page untouched."),
            "Deploy of abc123 failed checks, live page unchanged"
        );
        assert_eq!(pipe_text("#12: hello"), "#12 · hello");
    }
}
