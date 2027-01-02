//! The message box (ui-next `Composer.tsx`, `chat/Attach.tsx`, `chat/SlashMenu.tsx`,
//! `chat/AgentControls.tsx`; the context ring moved to `shell::usage_meter`): Enter sends,
//! Shift+Enter breaks the line, `/` opens the session's commands, files attach from the picker,
//! a paste or a drop. While a turn runs an empty box offers Stop; a typed message is sent and the
//! daemon queues it behind the running turn.

use std::cell::RefCell;
use std::collections::HashMap;

use frogg_client_core::{DaemonClient, FileUploadInput, SendMessageOptions};
use futures::FutureExt as _;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};
use wasm_bindgen::JsCast;

use super::chips::{AccountChip, ProviderChip};
use super::{
    client_or_toast, composer_size, mentions, quote, session_menu, session_state, toast_err,
};
use crate::components::{Ico, Icon, ModelPicker, Select, SelectOption, ThinkingSwitch};
use crate::native::picked::{check_limit, PickedFile};
use crate::shell::toast::ToastKind;
use crate::state::timeline::{sent, Row};
use crate::state::Session;

/// Images up to this size go to the model inline; anything else uploads as a file.
const INLINE_IMAGE_MAX: u64 = 20 * 1024 * 1024;

fn window_height() -> f64 {
    web_sys::window()
        .and_then(|w| w.inner_height().ok())
        .and_then(|h| h.as_f64())
        .unwrap_or(800.0)
}

#[derive(Clone, Debug, PartialEq)]
pub enum AttKind {
    Image {
        mime: String,
        data: String,
    },
    /// Streaming to the host; the signal is the fraction sent (0..=1).
    Uploading(RwSignal<f64>),
    File(Value),
    /// A fork's conversation context (`buildAgentForkContext`), sent as an attachment.
    Fork(Value),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Att {
    pub id: u64,
    pub name: String,
    /// Bytes as picked (0 for a fork's context), for the upload label and dedupe.
    pub size: u64,
    pub kind: AttKind,
}

#[derive(Clone, Default)]
struct Draft {
    text: String,
    atts: Vec<Att>,
    /// A draft set aside with Ctrl+S; it comes back after the next send.
    stash: Option<Stash>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stash {
    pub text: String,
    pub atts: Vec<Att>,
}

thread_local! {
    /// The last mounted composer: where a timeline selection's Reply lands.
    static QUOTE_TARGET: std::cell::Cell<Option<(RwSignal<String>, NodeRef<leptos::html::Textarea>)>> =
        const { std::cell::Cell::new(None) };
}

/// `text` as markdown quote lines (`> `), followed by a blank line for the reply.
pub fn quote_markdown(text: &str) -> String {
    let body = text
        .trim()
        .lines()
        .map(|l| {
            if l.trim().is_empty() {
                ">".to_owned()
            } else {
                format!("> {l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!("{body}\n\n")
}

/// Appends `text` as a quote to the live composer and focuses it; false with no composer.
pub fn insert_quote(text: &str) -> bool {
    let Some((draft, input)) = QUOTE_TARGET.with(std::cell::Cell::get) else {
        return false;
    };
    let q = quote_markdown(text);
    if draft
        .try_update(|d| {
            if !d.is_empty() && !d.ends_with("\n\n") {
                d.push_str(if d.ends_with('\n') { "\n" } else { "\n\n" });
            }
            d.push_str(&q);
        })
        .is_none()
    {
        return false;
    }
    if let Some(el) = input.get_untracked() {
        let _ = el.focus();
        // After the text, and the quote editor it brings up, have landed.
        request_animation_frame(move || {
            let n = el.value().encode_utf16().count() as u32;
            let _ = el.set_selection_range(n, n);
        });
    }
    true
}

/// Uploads stream into the live composer only: a saved draft keeps what has landed.
fn settled(atts: &[Att]) -> Vec<Att> {
    atts.iter()
        .filter(|a| !matches!(a.kind, AttKind::Uploading(_)))
        .cloned()
        .collect()
}

/// "Stashed “first line” · back after you send · Ctrl+S to restore now".
pub fn stash_note(s: &Stash) -> String {
    let first = s.text.lines().next().unwrap_or("").trim();
    let what = if first.is_empty() {
        let n = s.atts.len();
        format!("{n} attachment{}", if n == 1 { "" } else { "s" })
    } else if first.chars().count() > 48 {
        format!("“{}…”", first.chars().take(48).collect::<String>())
    } else {
        format!("“{first}”")
    };
    format!("Stashed {what} · back after you send · Ctrl+S to restore now")
}

/// A `!cmd` typed (the host runs it as a shell command).
pub fn is_shell_escape(text: &str) -> bool {
    let mut t = text.trim_start().chars();
    t.next() == Some('!') && t.next().is_some_and(|c| !c.is_whitespace())
}

thread_local! {
    /// Unsent drafts per session, so switching sessions keeps what was typed.
    static DRAFTS: RefCell<HashMap<String, Draft>> = RefCell::new(HashMap::new());
    static NEXT_ATT: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

fn next_att() -> u64 {
    NEXT_ATT.with(|n| {
        let v = n.get();
        n.set(v + 1);
        v
    })
}

fn base64(bytes: &[u8]) -> String {
    let bin: String = bytes.iter().map(|b| *b as char).collect();
    web_sys::window()
        .and_then(|w| w.btoa(&bin).ok())
        .unwrap_or_default()
}

/// Whether an attachment with this name and size is already on the message.
pub fn is_dup(atts: &[Att], name: &str, size: u64) -> bool {
    atts.iter()
        .any(|a| a.name == name && a.size == size && !matches!(a.kind, AttKind::Fork(_)))
}

/// "512 B", "1.5 KB", "12 MB" (ui-next `formatBytes`).
pub fn format_bytes(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let units = ["KB", "MB", "GB", "TB"];
    let mut v = n as f64 / 1024.0;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if v >= 10.0 {
        format!("{} {}", v.round(), units[i])
    } else {
        format!("{} {}", (v * 10.0).round() / 10.0, units[i])
    }
}

/// Turns picked files into attachments: images inline, the rest uploaded to the host.
async fn attach(files: Vec<PickedFile>, atts: RwSignal<Vec<Att>>) {
    for f in files {
        // The same file picked, pasted or dropped twice rides along once.
        if atts.with_untracked(|a| is_dup(a, &f.name, f.size)) {
            continue;
        }
        if let Err(e) = check_limit(&f.name, f.size) {
            toast_err("File not attached", e);
            continue;
        }
        let id = next_att();
        if f.mime.starts_with("image/") && f.size <= INLINE_IMAGE_MAX {
            let data = match f.bytes(INLINE_IMAGE_MAX).await {
                Ok(bytes) => base64(&bytes),
                Err(e) => {
                    toast_err(&format!("Could not read {}", f.name), e);
                    continue;
                }
            };
            // Attached again while this one was being read.
            if atts.with_untracked(|a| is_dup(a, &f.name, f.size)) {
                continue;
            }
            atts.update(|a| {
                a.push(Att {
                    id,
                    name: f.name.clone(),
                    size: f.size,
                    kind: AttKind::Image {
                        mime: f.mime.clone(),
                        data,
                    },
                })
            });
            continue;
        }
        let Some(client) = client_or_toast() else {
            continue;
        };
        let progress = RwSignal::new(0.0);
        atts.update(|a| {
            a.push(Att {
                id,
                name: f.name.clone(),
                size: f.size,
                kind: AttKind::Uploading(progress),
            })
        });
        spawn_local(async move {
            // Removing the chip aborts the upload on the daemon (see `upload_file_stream_cancellable`).
            let gone = move || {
                atts.try_with_untracked(|a| !a.iter().any(|x| x.id == id))
                    .unwrap_or(true)
            };
            let read = |start, end| f.read(start, end).boxed_local();
            let mime = if f.mime.is_empty() {
                "application/octet-stream".to_owned()
            } else {
                f.mime.clone()
            };
            let res = client
                .upload_file_stream_cancellable(
                    FileUploadInput {
                        file_name: f.name.clone(),
                        mime_type: mime,
                        size: f.size,
                        modified_at: None,
                        chunk_size: None,
                        read: &read,
                        on_progress: Some(&|sent: u64, total: u64| {
                            if total > 0 {
                                progress.try_set(sent as f64 / total as f64);
                            }
                        }),
                    },
                    &gone,
                )
                .await;
            if gone() {
                return;
            }
            let file = res
                .map_err(|e| e.to_string())
                .and_then(|r| match (r.file, r.error) {
                    (_, Some(e)) => Err(e),
                    (Value::Null, None) => Err("upload failed".into()),
                    (file, None) => Ok(file),
                });
            match file {
                Ok(v) => atts.update(|a| {
                    if let Some(x) = a.iter_mut().find(|x| x.id == id) {
                        x.kind = AttKind::File(v);
                    }
                }),
                Err(e) => {
                    atts.update(|a| a.retain(|x| x.id != id));
                    toast_err(&format!("Could not upload {}", f.name), e);
                }
            }
        });
    }
}

/// The pictures a paste attaches (ui-next `pasteRules`): none when the text should paste instead.
pub fn paste_pictures(ev: &leptos::ev::ClipboardEvent) -> Vec<web_sys::File> {
    let files = transfer_files(ev.as_ref(), "clipboardData");
    if files.is_empty() {
        return files;
    }
    let text = ev
        .clipboard_data()
        .and_then(|d| d.get_data("text/plain").ok())
        .unwrap_or_default();
    let meta: Vec<(String, String)> = files.iter().map(|f| (f.name(), f.type_())).collect();
    let keep = crate::native::sniff::pictures_to_attach(&meta, &text);
    keep.into_iter().map(|i| files[i].clone()).collect()
}

/// Reads the `File`s of a paste or drop (`DataTransfer.files`) into picks.
pub fn transfer_files(ev: &web_sys::Event, field: &str) -> Vec<web_sys::File> {
    let Ok(dt) = js_sys::Reflect::get(ev, &field.into()) else {
        return Vec::new();
    };
    let Ok(files) = js_sys::Reflect::get(&dt, &"files".into()) else {
        return Vec::new();
    };
    let Ok(list) = files.dyn_into::<web_sys::FileList>() else {
        return Vec::new();
    };
    (0..list.length()).filter_map(|i| list.get(i)).collect()
}

pub async fn read_files(files: Vec<web_sys::File>) -> Vec<PickedFile> {
    let mut out = Vec::new();
    for file in files {
        let mut f = PickedFile::from_web(file);
        crate::native::sniff::fix_type(&mut f).await;
        // A picture pasted with no file behind it gets a readable name.
        if f.mime.starts_with("image/") && crate::native::sniff::is_unnamed(&f.name) {
            f.name = crate::native::sniff::pasted_name(&f.mime);
        }
        out.push(f);
    }
    out
}

/// Sends a message with its attachments: images inline, uploaded files and fork context as
/// `attachments[]`. Also the held-message send in `session_state`.
pub(super) async fn send(
    agent_id: &str,
    text: &str,
    atts: &[Att],
    people: &[(super::people::Person, super::people::Pick)],
) -> Result<(), String> {
    let client = crate::state::get().conn.client();
    send_on(
        &client.ok_or("Not connected to a host")?,
        agent_id,
        text,
        atts,
        people,
    )
    .await
}

/// [`send`] to an agent of `client`'s host.
pub async fn send_on(
    client: &DaemonClient,
    agent_id: &str,
    text: &str,
    atts: &[Att],
    people: &[(super::people::Person, super::people::Pick)],
) -> Result<(), String> {
    let app = crate::state::get();
    // A send while a turn runs steers it unless the user chose Interrupt. Interrupting cancels the
    // turn and every background subagent it started; the daemon has no queue mode, so Queue steers.
    let busy = match app.prefs.get_untracked::<String>("busyEnter").as_str() {
        "interrupt" => "interrupt",
        _ => "steer",
    };
    let images: Vec<Value> = atts
        .iter()
        .filter_map(|a| match &a.kind {
            AttKind::Image { mime, data } => Some(json!({ "data": data, "mimeType": mime })),
            _ => None,
        })
        .collect();
    let files: Vec<Value> = atts
        .iter()
        .filter_map(|a| match &a.kind {
            AttKind::File(v) | AttKind::Fork(v) => Some(v.clone()),
            _ => None,
        })
        .collect();
    // The id comes back on the user message, so its bubble can show what was attached.
    let message_id = sent::new_message_id();
    sent::mark_local(&message_id);
    sent::remember(
        &message_id,
        atts.iter()
            .filter_map(|a| {
                let (kind, uri) = match &a.kind {
                    AttKind::Image { mime, data } => {
                        ("image", Some(format!("data:{mime};base64,{data}")))
                    }
                    AttKind::File(_) => ("file", None),
                    AttKind::Fork(_) => ("fork", None),
                    _ => return None,
                };
                Some(sent::SentAtt {
                    id: a.id.to_string(),
                    kind: kind.into(),
                    name: a.name.clone(),
                    uri,
                })
            })
            .collect(),
    );
    let text = match mentions::ref_note(text) {
        Some(note) => format!("{text}{note}"),
        None => text.to_owned(),
    };
    // Written to a person or device: the agent reads it with the next prompt.
    let to_people = super::people::holds(&client)
        && !super::people::addressed(&text, &super::people::reachable(people)).is_empty();
    client
        .send_message(
            agent_id,
            &text,
            SendMessageOptions {
                message_id: Some(message_id),
                images: (!images.is_empty()).then_some(Value::Array(images)),
                attachments: (!files.is_empty()).then_some(Value::Array(files)),
                active_turn_behavior: Some(busy.into()),
                to_people,
                ..Default::default()
            },
        )
        .await
        .map_err(|e| e.to_string())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub name: String,
    pub description: String,
    pub argument_hint: Option<String>,
    pub skill: bool,
}

impl Command {
    fn from_value(c: &Value) -> Option<Self> {
        let s = |k: &str| c.get(k).and_then(Value::as_str);
        Some(Command {
            name: s("name")?.to_owned(),
            description: s("description").unwrap_or("").to_owned(),
            argument_hint: s("argumentHint")
                .filter(|h| !h.is_empty())
                .map(str::to_owned),
            skill: s("kind") == Some("skill"),
        })
    }
}

/// The app's own command: a side chat about this session.
fn side_chat_command() -> Command {
    Command {
        name: "btw".into(),
        description: "Ask in a side chat, deleted when you close it".into(),
        argument_hint: Some("question".into()),
        skill: false,
    }
}

/// What `/btw …` asks; None for any other text.
fn side_question(text: &str) -> Option<&str> {
    let rest = text.trim().strip_prefix("/btw")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// Prefix matches first, then name or description matches; commands before skills; at most 40.
pub fn match_commands(all: &[Command], q: &str) -> Vec<Command> {
    let q = q.to_lowercase();
    let mut scored: Vec<(u8, u8, &Command)> = all
        .iter()
        .filter_map(|c| {
            let n = c.name.to_lowercase();
            let rank = if n.starts_with(&q) {
                0
            } else if n.contains(&q) || c.description.to_lowercase().contains(&q) {
                1
            } else {
                return None;
            };
            Some((u8::from(c.skill), rank, c))
        })
        .collect();
    // Stable: equal keys keep the host's order.
    scored.sort_by_key(|(k, r, _)| (*k, *r));
    scored
        .into_iter()
        .take(40)
        .map(|(_, _, c)| c.clone())
        .collect()
}

#[component]
pub fn Composer(
    agent_id: String,
    session: Memo<Option<Session>>,
    /// The timeline, for the provider chip and whether a clean cut has anything to summarise.
    #[prop(into)]
    rows: Signal<Vec<Row>>,
    #[prop(into)] online: Signal<bool>,
    #[prop(into)] provider: Signal<String>,
    #[prop(optional)] compact: bool,
    /// Set while a draft is written (presence "typing").
    #[prop(optional)]
    typing: Option<RwSignal<bool>>,
    /// No-agent mode (Home's "ask anything"): the text goes here instead of to an agent, and
    /// the agent-only controls (attachments, slash commands, clean cut, agent chips) are hidden.
    /// `agent_id` then only keys the draft and the remembered size.
    #[prop(optional)]
    on_send: Option<Callback<String>>,
    /// Replaces the default "Message <provider> — / commands".
    #[prop(optional, into)]
    placeholder: Option<String>,
    /// Static chips shown in place of the agent chips (no-agent mode).
    #[prop(optional)]
    chips: Vec<String>,
    /// In a side chat's window: no clean cut and no side chat of its own, and what other parts of
    /// the app write into a composer goes to the session's.
    #[prop(optional)]
    side: bool,
) -> impl IntoView {
    let agentless = on_send.is_some();
    let can_side = Memo::new(move |_| {
        !agentless && !side && online.get() && session_state::has_feature("agentSideChat")
    });
    let mut draft = DRAFTS.with(|d| d.borrow().get(&agent_id).cloned().unwrap_or_default());
    // A fork's context waits to ride along with the new session's first message.
    if let Some(f) = session_menu::take_fork_draft(&agent_id) {
        draft.atts.insert(
            0,
            Att {
                id: next_att(),
                name: f.name,
                size: 0,
                kind: AttKind::Fork(f.context),
            },
        );
    }
    let text = RwSignal::new(draft.text);
    // Client plugins' ctx.composer.insertText writes into the latest composer (#184).
    if !side {
        crate::plugins::runtime::register_composer(text);
    }
    on_cleanup(move || crate::plugins::runtime::unregister_composer(text));
    let atts = RwSignal::new(draft.atts);
    let stash = RwSignal::new(draft.stash);
    let sending = RwSignal::new(false);
    // A send pressed while files upload (`Some(cut)`), fired once they finish.
    let send_after_upload = RwSignal::new(None::<bool>);
    // dragenter/dragleave fire for every child crossed: a depth count keeps the highlight steady.
    let drag_depth = RwSignal::new(0i32);
    let drop_over = Memo::new(move |_| drag_depth.get() > 0);
    let commands = RwSignal::new(None::<Vec<Command>>);
    let command_error = RwSignal::new(false);
    let hi = RwSignal::new(0usize);
    let slash_closed = RwSignal::new(false);
    // `@agent` mentions: the caret (byte offset) and whether Escape closed the list.
    let caret = RwSignal::new(0usize);
    let mention_closed = RwSignal::new(false);
    let mention_hi = RwSignal::new(0usize);
    let hl = NodeRef::<leptos::html::Div>::new();
    let input = NodeRef::<leptos::html::Textarea>::new();
    let id = StoredValue::new(agent_id.clone());
    if !side {
        QUOTE_TARGET.with(|c| c.set(Some((text, input))));
    }
    on_cleanup(move || {
        QUOTE_TARGET.with(|c| {
            if c.get().is_some_and(|(t, _)| t == text) {
                c.set(None);
            }
        })
    });

    // Keep the draft across remounts and session switches.
    Effect::new(move |_| {
        let d = Draft {
            text: text.get(),
            atts: atts.with(|a| settled(a)),
            stash: stash.get(),
        };
        DRAFTS.with(|m| m.borrow_mut().insert(id.get_value(), d));
    });

    let running = Memo::new(move |_| {
        session
            .get()
            .map(|s| s.agent.status == "running")
            .unwrap_or(false)
    });
    if let Some(typing) = typing {
        Effect::new(move |_| typing.set(text.with(|t| !t.trim().is_empty())));
        on_cleanup(move || {
            typing.try_set(false);
        });
    }
    // The scissors send: a clean cut first, then this message goes to the fresh conversation.
    let can_cut = Memo::new(move |_| {
        !agentless && !side && online.get() && session_state::has_feature("agentCleanCut")
    });
    let cut_blocked = Memo::new(move |_| {
        if running.get() {
            Some("Wait for the turn to finish to make a clean cut")
        } else if !rows.with(|r| {
            r.iter()
                .any(|x| x.entry.with_untracked(|e| e.kind() == "user_message"))
        }) {
            Some("Nothing to summarise yet")
        } else {
            None
        }
    });
    let empty = move || text.with(|t| t.trim().is_empty()) && atts.with(Vec::is_empty);
    let uploading =
        move || atts.with(|a| a.iter().any(|x| matches!(x.kind, AttKind::Uploading(_))));

    // The input's height: follows the text in auto (a hidden mirror wraps like the input and
    // gives the text's own height), glides between sizes, tracks a grip drag 1:1 and is
    // remembered per session.
    let min_h = if compact { 40.0 } else { 48.0 };
    let bar_ref = NodeRef::<leptos::html::Div>::new();
    super::composer_fit::use_composer_fit(bar_ref);
    let size = RwSignal::new(composer_size::load(&agent_id));
    let content = RwSignal::new(min_h);
    let win_h = RwSignal::new(window_height());
    let resize = window_event_listener(leptos::ev::resize, move |_| win_h.set(window_height()));
    on_cleanup(move || resize.remove());
    let drag = RwSignal::new(None::<f64>);
    let drag_start = StoredValue::new((0.0f64, 0.0f64));
    let mirror = NodeRef::<leptos::html::Div>::new();
    let bounds = move || composer_size::bounds(min_h, win_h.get());
    let height = Memo::new(move |_| {
        drag.get()
            .unwrap_or_else(|| composer_size::target_height(size.get(), content.get(), bounds()))
    });
    let set_size = move |s: composer_size::Size| {
        size.set(s);
        composer_size::save(&id.get_value(), s);
    };
    let measure = move || {
        if let Some(m) = mirror.try_get_untracked().flatten() {
            let _ = content.try_set(f64::from(m.offset_height()));
        }
    };
    Effect::new(move |_| {
        text.track();
        win_h.track();
        request_animation_frame(measure);
    });
    let expanded = move || size.get() != composer_size::Size::Auto;
    let toggle_size = move || {
        set_size(if size.get_untracked() == composer_size::Size::Auto {
            composer_size::Size::Expanded
        } else {
            composer_size::Size::Auto
        })
    };
    // After a send the big editor folds back; a height the user dragged to stays.
    let collapse = move || {
        if size.get_untracked() == composer_size::Size::Expanded {
            set_size(composer_size::Size::Auto);
        }
    };
    let grip_down = move |ev: leptos::ev::PointerEvent| {
        ev.prevent_default();
        if let Some(t) = ev
            .current_target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        {
            let _ = t.set_pointer_capture(ev.pointer_id());
        }
        let h = height.get_untracked();
        drag_start.set_value((f64::from(ev.client_y()), h));
        drag.set(Some(h));
    };
    let grip_move = move |ev: leptos::ev::PointerEvent| {
        if drag.get_untracked().is_none() {
            return;
        }
        let (y0, h0) = drag_start.get_value();
        let b = bounds();
        drag.set(Some(
            (h0 - (f64::from(ev.client_y()) - y0)).clamp(b.min, b.max),
        ));
    };
    let grip_up = move |_: leptos::ev::PointerEvent| {
        let Some(end) = drag.get_untracked() else {
            return;
        };
        drag.set(None);
        set_size(composer_size::settle_drag(
            end,
            content.get_untracked(),
            bounds(),
        ));
    };

    let slash_query = Memo::new(move |_| {
        if agentless {
            return None;
        }
        let t = text.get();
        let q = t.strip_prefix('/')?;
        (!q.contains(char::is_whitespace) && !slash_closed.get()).then(|| q.to_owned())
    });
    let requested = StoredValue::new(false);
    Effect::new(move |_| {
        if agentless || slash_query.get().is_none() || requested.get_value() {
            return;
        }
        let Some(c) = crate::state::get().conn.client() else {
            return;
        };
        requested.set_value(true);
        let agent = id.get_value();
        spawn_local(async move {
            let res = c
                .list_commands(&agent, None)
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| serde_json::to_value(r).map_err(|e| e.to_string()));
            let list = match res {
                Ok(v) if v.get("error").is_none_or(Value::is_null) => v
                    .get("commands")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Command::from_value).collect())
                    .unwrap_or_default(),
                _ => {
                    command_error.set(true);
                    Vec::new()
                }
            };
            commands.set(Some(list));
        });
    });
    let matches = Memo::new(move |_| {
        let Some(q) = slash_query.get() else {
            return Vec::new();
        };
        let mut all = commands.with(|c| c.clone().unwrap_or_default());
        if can_side.get() {
            let own = side_chat_command();
            all.retain(|c| c.name != own.name);
            all.insert(0, own);
        }
        match_commands(&all, &q)
    });
    let pick = move |c: Command| {
        text.set(format!("/{} ", c.name));
        slash_closed.set(true);
        if let Some(el) = input.get_untracked() {
            let _ = el.focus();
        }
    };

    // Sessions an `@` can name: the host's others, newest first.
    let known = Memo::new(move |_| {
        if agentless {
            return Vec::new();
        }
        let me = id.get_value();
        mentions::known_sessions()
            .into_iter()
            .filter(|k| k.id != me)
            .collect::<Vec<_>>()
    });
    let mention = Memo::new(move |_| {
        if agentless || mention_closed.get() || slash_query.get().is_some() {
            return None;
        }
        text.with(|t| mentions::active_mention(t, caret.get()))
    });
    let naming = Memo::new(move |_| mention.with(Option::is_some));
    Effect::new(move |_| {
        if naming.get() {
            super::people::refresh();
        }
    });
    let mention_matches = Memo::new(move |_| {
        let Some((_, q)) = mention.get() else {
            return Vec::new();
        };
        known.with(|k| mentions::match_agents(k, &q, 8))
    });
    // People (user-profiles phase 3): Enter mentions, Tab assigns; notified after the send.
    let person_matches = Memo::new(move |_| {
        let Some((_, q)) = mention.get() else {
            return Vec::new();
        };
        super::people::match_people(&super::people::people(), &q, 5)
    });
    let picked = RwSignal::new(Vec::<(super::people::Person, super::people::Pick)>::new());
    let sync_caret = move || {
        if let Some(el) = input.get_untracked() {
            let v = el.value();
            let u = el.selection_start().ok().flatten().unwrap_or(0) as usize;
            caret.set(mentions::byte_of_utf16(&v, u));
        }
    };
    let pick_mention = move |k: mentions::Known| {
        let Some((at, _)) = mention.get_untracked() else {
            return;
        };
        let token = mentions::mention_token(&k);
        let (next, pos) =
            text.with_untracked(|t| mentions::apply_mention(t, at, caret.get_untracked(), &token));
        let u = mentions::utf16_of_byte(&next, pos) as u32;
        text.set(next);
        caret.set(pos);
        mention_hi.set(0);
        if let Some(el) = input.get_untracked() {
            let _ = el.focus();
            // After the value lands from `prop:value`.
            request_animation_frame(move || {
                let _ = el.set_selection_range(u, u);
            });
        }
    };

    let pick_person = move |p: super::people::Person, kind: super::people::Pick| {
        let Some((at, _)) = mention.get_untracked() else {
            return;
        };
        let (next, pos) =
            text.with_untracked(|t| mentions::apply_mention(t, at, caret.get_untracked(), &p.name));
        let u = mentions::utf16_of_byte(&next, pos) as u32;
        text.set(next);
        caret.set(pos);
        mention_hi.set(0);
        picked.update(|v| v.push((p, kind)));
        if let Some(el) = input.get_untracked() {
            let _ = el.focus();
            request_animation_frame(move || {
                let _ = el.set_selection_range(u, u);
            });
        }
    };

    // A stashed draft comes back once the message it made way for has gone.
    let restore = move || {
        collapse();
        let s = stash.get_untracked();
        stash.set(None);
        match s {
            Some(s) => {
                text.set(s.text);
                atts.set(s.atts);
            }
            None => {
                text.set(String::new());
                atts.set(Vec::new());
            }
        }
    };
    // Ctrl+S, as in Claude Code: set the draft aside, or swap it with the one set aside. Files
    // still uploading stay put, since their upload lands on the composer's current list.
    let toggle_stash = move || {
        let t = text.get_untracked();
        let (uploading, keep): (Vec<Att>, Vec<Att>) = atts
            .get_untracked()
            .into_iter()
            .partition(|a| matches!(a.kind, AttKind::Uploading(_)));
        let cur = (!t.is_empty() || !keep.is_empty()).then_some(Stash {
            text: t,
            atts: keep,
        });
        let prev = stash.get_untracked();
        if cur.is_none() && prev.is_none() {
            return;
        }
        let (pt, mut pa) = prev.map(|p| (p.text, p.atts)).unwrap_or_default();
        pa.extend(uploading);
        text.set(pt);
        atts.set(pa);
        stash.set(cur);
        hi.set(0);
        slash_closed.set(false);
    };
    let submit = move |cut: bool| {
        let t = text.get_untracked().trim().to_owned();
        let list = atts.get_untracked();
        if !online.get_untracked() || sending.get_untracked() || (t.is_empty() && list.is_empty()) {
            return;
        }
        if cut && cut_blocked.get_untracked().is_some() {
            return;
        }
        // Sent mid-upload: hold the send and fire it once the files land.
        if uploading() {
            send_after_upload.set(Some(cut));
            return;
        }
        send_after_upload.set(None);
        if let Some(f) = on_send {
            restore();
            f.run(t);
            return;
        }
        if let Some(q) = side_question(&t).filter(|_| can_side.get_untracked()) {
            if let Some(s) = session.get_untracked() {
                let ask = (!q.is_empty() || !list.is_empty()).then(|| (q.to_owned(), list));
                restore();
                crate::state::side_chats::store().open(&s, ask);
            }
            return;
        }
        let agent = id.get_value();
        let named = picked.get_untracked();
        let all = super::people::reachable(&named);
        let named = super::people::with_addressed(&t, named, &all);
        // A move or clean cut is rewriting the conversation: hold the message until it lands.
        // Not one to a person: it starts no turn, and joined to what is typed next it would keep
        // that from the agent, or a command from being one.
        let note = session_state::has_feature("messageToPeople")
            && !super::people::addressed(&t, &all).is_empty();
        if !note && (cut || session_state::busy(&agent)) {
            session_state::queue_message(&agent, &t, list, named);
            picked.set(Vec::new());
            restore();
            if cut && !session_state::busy(&agent) {
                let a = agent.clone();
                session_state::run_session_op(
                    &agent,
                    session_state::cut_text(),
                    session_state::clean_cut(a, serde_json::Map::new()),
                );
            }
            return;
        }
        sending.set(true);
        spawn_local(async move {
            // The people named in it hear about it only once the message was accepted, from the
            // host it went to. A failed send keeps them for the next try.
            let client = crate::state::config::need();
            let sent = send(&agent, &t, &list, &named).await;
            if let (Ok(()), Ok(c)) = (&sent, client) {
                super::people::notify(c, agent.clone(), t, named);
                picked.try_set(Vec::new());
            }
            match sent {
                // The composer can be gone by now (session switched mid-send): its signals
                // are disposed, so settle the saved draft instead of touching them.
                Ok(()) if sending.is_disposed() => DRAFTS.with(|m| {
                    if let Some(d) = m.borrow_mut().get_mut(&agent) {
                        let s = d.stash.take();
                        d.text = s.as_ref().map(|s| s.text.clone()).unwrap_or_default();
                        d.atts = s.map(|s| s.atts).unwrap_or_default();
                    }
                }),
                Ok(()) => restore(),
                Err(e) => toast_err("Message not sent", e),
            }
            sending.try_set(false);
        });
    };
    Effect::new(move |_| {
        if send_after_upload.get().is_some() && !uploading() {
            if let Some(cut) = send_after_upload.get_untracked() {
                submit(cut);
            }
        }
    });
    let stop = move || {
        let Some(c) = client_or_toast() else {
            return;
        };
        let agent = id.get_value();
        spawn_local(async move {
            if let Err(e) = c.cancel_agent(&agent).await {
                toast_err("Could not stop", e);
            }
        });
    };
    let pick_files = move || {
        if !online.get_untracked() {
            return;
        }
        spawn_local(async move {
            match crate::native::pick_files(true).await {
                Ok(files) => attach(files, atts).await,
                Err(e) => toast_err("Could not open files", e),
            }
        });
    };

    let editor: super::quote_editor::EditorRef = StoredValue::new_local(None);
    let on_key = move |ev: leptos::ev::KeyboardEvent| {
        let k = ev.key();
        if (ev.ctrl_key() || ev.meta_key())
            && !ev.alt_key()
            && !ev.shift_key()
            && k.eq_ignore_ascii_case("s")
        {
            ev.prevent_default();
            toggle_stash();
            return;
        }
        if k == "Tab" && ev.shift_key() && !ev.ctrl_key() && !ev.meta_key() && !ev.alt_key() {
            ev.prevent_default();
            crate::state::modes::cycle_agent(&id.get_value());
            return;
        }
        let mm = mention_matches.get_untracked();
        let pm = person_matches.get_untracked();
        let total = pm.len() + mm.len();
        if mention.get_untracked().is_some() {
            match k.as_str() {
                "ArrowDown" | "ArrowUp" if total > 0 => {
                    ev.prevent_default();
                    let n = total;
                    mention_hi.update(|h| {
                        *h = if k == "ArrowDown" {
                            (*h + 1) % n
                        } else {
                            (*h + n - 1) % n
                        }
                    });
                    return;
                }
                "Tab" | "Enter" if !ev.shift_key() && total > 0 => {
                    ev.prevent_default();
                    let i = mention_hi.get_untracked().min(total - 1);
                    if i < pm.len() {
                        let kind = if k == "Tab" {
                            super::people::Pick::Assign
                        } else {
                            super::people::Pick::Mention
                        };
                        pick_person(pm[i].clone(), kind);
                    } else {
                        pick_mention(mm[i - pm.len()].clone());
                    }
                    return;
                }
                "Escape" => {
                    mention_closed.set(true);
                    return;
                }
                _ => {}
            }
        }
        let m = matches.get_untracked();
        if slash_query.get_untracked().is_some() && !m.is_empty() {
            match k.as_str() {
                "ArrowDown" | "ArrowUp" => {
                    ev.prevent_default();
                    let n = m.len();
                    hi.update(|h| {
                        *h = if k == "ArrowDown" {
                            (*h + 1) % n
                        } else {
                            (*h + n - 1) % n
                        }
                    });
                    return;
                }
                "Tab" | "Enter" if !ev.shift_key() => {
                    ev.prevent_default();
                    pick(m[hi.get_untracked().min(m.len() - 1)].clone());
                    return;
                }
                _ => {}
            }
        }
        if k == "Escape" && slash_query.get_untracked().is_some() {
            slash_closed.set(true);
            return;
        }
        // In a quote, Enter leaves it and Shift/Ctrl/⌘+Enter adds a line to it.
        if editor
            .get_value()
            .is_some_and(|e| e.key(&ev, sending.get_untracked()))
        {
            return;
        }
        // On touch screens Enter is a new line and the button sends, as in ui-next.
        if enter_sends(&ev) {
            ev.prevent_default();
            submit(false);
        }
    };
    let on_paste = move |ev: leptos::ev::ClipboardEvent| {
        if agentless || !online.get_untracked() {
            return;
        }
        let files = paste_pictures(&ev);
        if files.is_empty() {
            return;
        }
        ev.prevent_default();
        spawn_local(async move { attach(read_files(files).await, atts).await });
    };
    let on_drop = move |ev: leptos::ev::DragEvent| {
        ev.prevent_default();
        drag_depth.set(0);
        let files = transfer_files(ev.as_ref(), "dataTransfer");
        if !agentless && !files.is_empty() && online.get_untracked() {
            spawn_local(async move { attach(read_files(files).await, atts).await });
        }
    };

    let placeholder = move || {
        placeholder
            .clone()
            .unwrap_or_else(|| format!("Message {} — / commands", provider.get()))
    };
    view! {
        <div class="composer" class:compact=compact>
            <Show when=move || mention.get().is_some()>
                <div class="slash mention-list floating up m-pop-up" role="menu" aria-label="Mention a person, device or agent">
                    {move || {
                        let m = mention_matches.get();
                        let pm = person_matches.get();
                        if m.is_empty() && pm.is_empty() {
                            return view! { <div class="slash-empty t-label">"No matching people, devices or agents"</div> }.into_any();
                        }
                        let h = mention_hi.get().min(m.len() + pm.len() - 1);
                        let off = pm.len();
                        let mut out = Vec::new();
                        if !pm.is_empty() {
                            out.push(view! { <div class="slash-head t-label">"People and devices · ↵ mention · ⇥ assign"</div> }.into_any());
                        }
                        for (i, p) in pm.into_iter().enumerate() {
                            let pp = p.clone();
                            out.push(view! {
                                <button
                                    class="opt slash-opt mention-opt"
                                    class:on=i == h
                                    role="menuitem"
                                    on:mousedown=move |ev| {
                                        ev.prevent_default();
                                        pick_person(pp.clone(), super::people::Pick::Mention);
                                    }
                                >
                                    <span class="mention-row">
                                        {if p.device {
                                            view! { <Icon ico=Ico::Monitor size=12.0 class="agent-chip-ico" /> }.into_any()
                                        } else {
                                            view! { <span class="mention-initials t-mono">{p.initials.clone()}</span> }.into_any()
                                        }}
                                        <span class="mention-title">{p.name.clone()}</span>
                                    </span>
                                    <span class="slash-desc">{p.sub()}</span>
                                </button>
                            }.into_any());
                        }
                        if !m.is_empty() {
                            out.push(view! { <div class="slash-head t-label">"Agents"</div> }.into_any());
                        }
                        for (i, k) in m.into_iter().enumerate() {
                            let i = i + off;
                            let kk = k.clone();
                            let sid = mentions::session_id(&k.id);
                            out.push(view! {
                                <button
                                    class="opt slash-opt mention-opt"
                                    class:on=i == h
                                    role="menuitem"
                                    on:mousedown=move |ev| {
                                        ev.prevent_default();
                                        pick_mention(kk.clone());
                                    }
                                >
                                    <span class="mention-row">
                                        <Icon ico=Ico::Bot size=12.0 class="agent-chip-ico" />
                                        <span class="mention-title">{k.title.clone()}</span>
                                    </span>
                                    <span class="slash-desc t-mono">{sid}</span>
                                </button>
                            }.into_any());
                        }
                        out.into_any()
                    }}
                </div>
            </Show>
            <Show when=move || slash_query.get().is_some()>
                <div class="slash floating up m-pop-up">
                    {move || {
                        let m = matches.get();
                        if m.is_empty() && commands.with(Option::is_none) {
                            return view! { <div class="slash-empty t-label">"loading commands…"</div> }.into_any();
                        }
                        if m.is_empty() {
                            let note = if command_error.get() {
                                "Commands unavailable; you can still type a command"
                            } else {
                                "No matching commands"
                            };
                            return view! { <div class="slash-empty t-label">{note}</div> }.into_any();
                        }
                        // Commands, then Skills; `match_commands` already orders them so.
                        let h = hi.get().min(m.len() - 1);
                        let mut out = Vec::new();
                        let mut group = None;
                        for (i, c) in m.into_iter().enumerate() {
                            if group != Some(c.skill) {
                                group = Some(c.skill);
                                let title = if c.skill { "Skills" } else { "Commands" };
                                out.push(view! { <div class="slash-head t-label">{title}</div> }.into_any());
                            }
                            let cc = c.clone();
                            out.push(view! {
                                <button
                                    class="opt slash-opt"
                                    class:on=i == h
                                    role="menuitem"
                                    on:mousedown=move |ev| {
                                        ev.prevent_default();
                                        pick(cc.clone());
                                    }
                                >
                                    <span class="slash-name t-mono">
                                        "/"{c.name}
                                        {c.argument_hint.map(|a| view! { <span class="slash-arg">{format!(" {a}")}</span> })}
                                    </span>
                                    {(!c.description.is_empty()).then(|| view! { <span class="slash-desc">{c.description}</span> })}
                                </button>
                            }.into_any());
                        }
                        out.into_any()
                    }}
                </div>
            </Show>
            <div
                class="composer-box cut cut-stroke"
                class:drop=move || drop_over.get()
                style="--c:10px"
                on:dragenter=move |ev: leptos::ev::DragEvent| {
                    if !agentless && online.get_untracked() {
                        ev.prevent_default();
                        drag_depth.update(|d| *d += 1);
                    }
                }
                on:dragover=move |ev: leptos::ev::DragEvent| {
                    if online.get_untracked() {
                        ev.prevent_default();
                    }
                }
                on:dragleave=move |_| drag_depth.update(|d| *d = (*d - 1).max(0))
                on:drop=on_drop
            >
                {move || stash.get().map(|s| view! {
                    <div class="composer-note t-mono">{stash_note(&s)}</div>
                })}
                {move || {
                    let cwd = session.with(|s| s.as_ref().map(|s| s.agent.cwd.clone()))?;
                    (online.get()
                        && atts.with(Vec::is_empty)
                        && text.with(|t| is_shell_escape(t))
                        && session_state::has_feature("agentShellEscape"))
                    .then(|| view! {
                        <div class="composer-note shell t-mono">
                            {format!("Shell command · runs in {cwd}; the output goes to the agent with your next message")}
                        </div>
                    })
                }}
                {move || {
                    if !online.get() || !session_state::has_feature("messageToPeople") {
                        return None;
                    }
                    let to = text.with(|t| super::people::addressed(t, &super::people::people()));
                    let name = to.first()?.name.clone();
                    Some(view! {
                        <div class="composer-note shell t-mono">
                            {format!("To {name} · the agent reads it with your next message")}
                        </div>
                    })
                }}
                <Show when=move || !atts.with(Vec::is_empty)>
                    <div class="att-chips">
                        <For
                            each=move || atts.get()
                            key=|a| (a.id, matches!(a.kind, AttKind::Uploading(_)))
                            children=move |a| {
                                let aid = a.id;
                                let ico = match a.kind {
                                    AttKind::Image { .. } => Ico::Image,
                                    AttKind::Fork(_) => Ico::Split,
                                    _ => Ico::FileText,
                                };
                                let size = a.size;
                                let progress = match a.kind {
                                    AttKind::Uploading(p) => Some(p),
                                    _ => None,
                                };
                                let up = progress.is_some();
                                // Image chips show a thumbnail that opens a preview (ui-next ddc8b770).
                                let uri = match &a.kind {
                                    AttKind::Image { mime, data } => Some(format!("data:{mime};base64,{data}")),
                                    _ => None,
                                };
                                let head = match uri {
                                    Some(uri) => {
                                        let name = a.name.clone();
                                        let src = uri.clone();
                                        view! {
                                            <button
                                                class="att-preview"
                                                aria-label=format!("Preview {name}")
                                                on:click=move |_| super::lightbox::open(src.clone(), name.clone())
                                            >
                                                <img class="att-thumb" src=uri alt="" />
                                                <span class="att-name t-mono">{a.name.clone()}</span>
                                            </button>
                                        }
                                        .into_any()
                                    }
                                    None => view! {
                                        <Icon ico=ico size=12.0 />
                                        <span class="att-name t-mono">{a.name.clone()}</span>
                                    }
                                    .into_any(),
                                };
                                let full = a.name.clone();
                                view! {
                                    <span class="att-chip m-enter" class:uploading=up title=full>
                                        {head}
                                        {progress.map(|p| view! {
                                            <span class="att-up t-label">
                                                {move || format!("{}% of {}", (p.get() * 100.0).floor() as u32, format_bytes(size))}
                                            </span>
                                            <span class="att-bar" style:width=move || format!("{:.1}%", p.get() * 100.0)></span>
                                        })}
                                        <button
                                            class="att-x"
                                            aria-label=if up { "Cancel upload" } else { "Remove" }
                                            on:click=move |_| atts.update(|l| l.retain(|x| x.id != aid))
                                        >
                                            <Icon ico=Ico::X size=11.0 />
                                        </button>
                                    </span>
                                }
                            }
                        />
                    </div>
                </Show>
                <div
                    class="composer-grip"
                    class:on=move || drag.get().is_some()
                    role="separator"
                    aria-orientation="horizontal"
                    aria-label="Drag to resize the message box"
                    on:pointerdown=grip_down
                    on:pointermove=grip_move
                    on:pointerup=grip_up
                    on:pointercancel=move |_| drag.set(None)
                >
                    <span class="composer-grip-bar"></span>
                </div>
                <div
                    class="composer-input-box"
                    class:dragging=move || drag.get().is_some()
                    style:height=move || format!("{}px", height.get())
                    on:keydown=on_key
                    on:keyup=move |_| sync_caret()
                    on:click=move |_| sync_caret()
                    on:paste=on_paste
                >
                <div class="composer-mirror" node_ref=mirror aria-hidden="true">
                    {move || text.with(|t| if quote::has_quote(t) {
                        quote::layout(t, |l| if l.is_empty() { " ".into_any() } else { l.to_owned().into_any() })
                    } else if t.is_empty() || t.ends_with('\n') {
                        format!("{t} ").into_any()
                    } else {
                        t.clone().into_any()
                    })}
                </div>
                <div class="composer-input composer-hl" node_ref=hl aria-hidden="true">
                    {move || text.with(|t| known.with(|k| if quote::has_quote(t) {
                        quote::layout(t, |l| mentions::highlight_view(l, k))
                    } else {
                        mentions::highlight_view(t, k)
                    }))}
                </div>
                <textarea
                    class="composer-input"
                    node_ref=input
                    rows="1"
                    placeholder=placeholder
                    prop:value=move || text.get()
                    readonly=move || sending.get()
                    on:input=move |ev| {
                        text.set(event_target_value(&ev));
                        hi.set(0);
                        slash_closed.set(false);
                        mention_closed.set(false);
                        mention_hi.set(0);
                        sync_caret();
                    }
                    on:scroll=move |_| {
                        if let (Some(t), Some(h)) = (input.get_untracked(), hl.get_untracked()) {
                            h.set_scroll_top(t.scroll_top());
                        }
                    }
                ></textarea>
                <super::quote_editor::QuoteEditor text=text input=input hl=hl editor=editor locked=sending />
                </div>
                <div class="composer-bar" node_ref=bar_ref>
                    {if agentless {
                        chips
                            .into_iter()
                            .map(|c| view! { <span class="chip">{c}</span> })
                            .collect_view()
                            .into_any()
                    } else {
                        view! {
                            <button
                                class="icon-btn"
                                aria-label="Attach images or files"
                                title="Images go to the model; files go to the host"
                                disabled=move || !online.get()
                                on:click=move |_| pick_files()
                            >
                                <Icon ico=Ico::Plus size=16.0 />
                            </button>
                            <span class="cc-k" data-k="provider"><ProviderChip session=session rows=rows compact=compact /></span>
                            <AgentControls session=session />
                            {(!crate::state::guest::on_untracked()).then(|| view! {
                                <span class="cc-k" data-k="account"><AccountChip session=session /></span>
                            })}
                            <super::usage_slot::UsageSlot session=session host=super::usage_slot::UsageHost::Composer />
                        }
                        .into_any()
                    }}
                    <span class="spacer"></span>
                    {(!side && !crate::state::guest::on_untracked()).then(|| view! { <PluginComposerActions session=session /> })}
                    <super::dictation::Dictation text=text on_auto_send=Callback::new(move |()| submit(false)) />
                    <button
                        class="icon-btn composer-expand"
                        aria-label=move || if expanded() { "Shrink the message box" } else { "Expand the message box" }
                        title=move || if expanded() { "Shrink the message box" } else { "Expand the message box" }
                        on:click=move |_| toggle_size()
                    >
                        {move || if expanded() {
                            view! { <Icon ico=Ico::Minimize2 size=14.0 /> }
                        } else {
                            view! { <Icon ico=Ico::Maximize2 size=14.0 /> }
                        }}
                    </button>
                    {move || {
                        if running.get() && empty() {
                            view! {
                                <button class="send stop cut" style="--c:6px" aria-label="Stop" title="Stop" on:click=move |_| stop()>
                                    <span class="stop-sq"></span>
                                </button>
                            }
                            .into_any()
                        } else {
                            let idle = empty() || !online.get() || sending.get();
                            let cut_btn = can_cut.get().then(|| {
                                let blocked = cut_blocked.get();
                                let off = idle || blocked.is_some();
                                let stops = session.with(|s| {
                                    s.as_ref().is_some_and(|s| {
                                        crate::state::background_work(&s.agent).in_session() > 0
                                    })
                                });
                                let tip = blocked.unwrap_or(if stops {
                                    "Send with a clean cut: stops its background work"
                                } else {
                                    "Send with a clean cut"
                                });
                                view! {
                                    <span class="cut-send-wrap">
                                        <span class="cut-send-tip t-mono">{tip}</span>
                                        <button
                                            class="cut-send cut cut-stroke"
                                            class:idle=off
                                            style="--c:6px"
                                            aria-label="Send with a clean cut"
                                            aria-disabled=off.to_string()
                                            title=blocked.unwrap_or("Summarises the conversation into a fresh one, then sends")
                                            on:click=move |_| if !off { submit(true) }
                                        >
                                            <Icon ico=Ico::Scissors size=14.0 />
                                        </button>
                                    </span>
                                }
                            });
                            view! {
                                {cut_btn}
                                <button
                                    class="send cut"
                                    class:idle=idle
                                    style="--c:6px"
                                    aria-label=if running.get() { "Queue" } else { "Send" }
                                    title=if running.get() { "Queue behind the running turn" } else { "Send" }
                                    disabled=idle
                                    on:click=move |_| submit(false)
                                >
                                    <Icon ico=Ico::ArrowUp size=16.0 stroke=2.2 />
                                </button>
                            }
                            .into_any()
                        }
                    }}
                </div>
            </div>
        </div>
    }
}

/// Plugin composer buttons (`contributes.composerActions`, #187): each calls its plugin RPC
/// with `{ agentId, cwd }` (null when the composer has no agent, e.g. Home).
#[component]
fn PluginComposerActions(session: Memo<Option<Session>>) -> impl IntoView {
    use crate::state::plugin_contrib as pc;
    move || {
        pc::store()
            .get()
            .composer_actions
            .into_iter()
            .map(|c| {
                let title = format!("{} ({})", c.title, c.plugin_id);
                let label = c.title.clone();
                view! {
                    <button
                        class="chip-btn composer-plugin-action"
                        title=title
                        aria-label=c.title.clone()
                        on:click=move |_| {
                            let s = session.get_untracked();
                            let p = pc::params(
                                s.as_ref().map(|s| s.agent.id.as_str()),
                                s.as_ref().map(|s| s.agent.cwd.as_str()),
                            );
                            pc::invoke(&c, p)
                        }
                    >
                        <Icon ico=Ico::Puzzle size=12.0 />
                        <span class="chip-t">{label}</span>
                    </button>
                }
            })
            .collect_view()
    }
}

/// A touch-first device, whose on-screen keyboard's Enter means a new line.
/// The chat composer's send key: Enter sends; Shift, Ctrl or ⌘+Enter is a new line; never while
/// an IME is composing, and on touch screens Enter is always a new line (the button sends).
/// Ctrl/⌘+Enter gets its newline inserted here, as textareas ignore it natively.
pub(crate) fn enter_sends(ev: &web_sys::KeyboardEvent) -> bool {
    if ev.key() != "Enter" || ev.is_composing() {
        return false;
    }
    if (ev.ctrl_key() || ev.meta_key()) && !ev.alt_key() {
        ev.prevent_default();
        insert_newline(ev);
        return false;
    }
    !ev.shift_key() && !touch_keyboard()
}

fn insert_newline(ev: &web_sys::KeyboardEvent) {
    use wasm_bindgen::JsCast;
    let Some(ta) = ev
        .target()
        .and_then(|t| t.dyn_into::<web_sys::HtmlTextAreaElement>().ok())
    else {
        return;
    };
    let v = ta.value();
    let units: Vec<u16> = v.encode_utf16().collect();
    let len = units.len() as u32;
    let start = ta.selection_start().ok().flatten().unwrap_or(len).min(len) as usize;
    let end = ta.selection_end().ok().flatten().unwrap_or(len).min(len) as usize;
    let mut out = String::from_utf16_lossy(&units[..start]);
    out.push('\n');
    out.push_str(&String::from_utf16_lossy(&units[end.max(start)..]));
    ta.set_value(&out);
    let caret = start as u32 + 1;
    let _ = ta.set_selection_range(caret, caret);
    if let Ok(e) = web_sys::Event::new_with_event_init_dict("input", &{
        let i = web_sys::EventInit::new();
        i.set_bubbles(true);
        i
    }) {
        let _ = ta.dispatch_event(&e);
    }
}

fn touch_keyboard() -> bool {
    web_sys::window()
        .and_then(|w| w.match_media("(pointer: coarse)").ok().flatten())
        .is_some_and(|m| m.matches())
}

fn opt_str(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_owned)
}

/// Options for a `Select` from `[{id, label, description}]`.
fn options_of(list: &[Value]) -> Vec<SelectOption> {
    list.iter()
        .filter_map(|m| {
            let id = opt_str(m, "id")?;
            Some(SelectOption {
                label: opt_str(m, "label").unwrap_or_else(|| id.clone()),
                value: id,
                hint: opt_str(m, "description"),
            })
        })
        .collect()
}

/// The model definition a session runs: its own model (or an alias of it), else the provider's
/// default when none is set.
pub fn model_def<'a>(defs: &'a [Value], model: Option<&str>) -> Option<&'a Value> {
    match model.filter(|m| !m.is_empty()) {
        Some(m) => defs.iter().find(|d| {
            d.get("id").and_then(Value::as_str) == Some(m)
                || d.get("aliases")
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(m)))
        }),
        None => defs
            .iter()
            .find(|d| d.get("isDefault").and_then(Value::as_bool) == Some(true)),
    }
}

/// The selected thinking level: the session's choice, what the provider applied, else the
/// model's default.
pub fn thinking_id(agent: &Value, def: Option<&Value>) -> Option<String> {
    opt_str(agent, "thinkingOptionId")
        .or_else(|| opt_str(agent, "effectiveThinkingOptionId"))
        .or_else(|| def.and_then(|d| opt_str(d, "defaultThinkingOptionId")))
        .or_else(|| {
            def?.get("thinkingOptions")?
                .as_array()?
                .iter()
                .find(|o| o.get("isDefault").and_then(Value::as_bool) == Some(true))
                .and_then(|o| opt_str(o, "id"))
        })
}

fn info_toast(title: &str, detail: String) {
    crate::state::get()
        .toasts
        .push(crate::shell::toast::Toast::new(ToastKind::Info, title.to_owned()).detail(detail));
}

/// Applies a thinking level to the session `id`, telling the user what the provider made of it.
fn set_thinking(id: String) -> Callback<String> {
    Callback::new(move |v: String| {
        let Some(c) = client_or_toast() else { return };
        let id = id.clone();
        spawn_local(async move {
            match c.set_agent_thinking_option(&id, Some(&v)).await {
                Ok(notice) => {
                    if let Some(m) = notice
                        .as_ref()
                        .and_then(|n| n.get("message"))
                        .and_then(Value::as_str)
                    {
                        info_toast("Thinking level", m.to_owned());
                    }
                }
                Err(e) => toast_err("Could not change thinking level", e),
            }
        });
    })
}

/// Model, thinking and mode pickers for the live session, fed by the host's provider snapshot.
#[component]
fn AgentControls(session: Memo<Option<Session>>) -> impl IntoView {
    let cfg = crate::state::config::get();
    Effect::new(move |_| {
        if cfg.providers.with(Option::is_none) && crate::state::get().conn.client().is_some() {
            cfg.load_providers();
        }
    });
    let agent = Memo::new(move |_| session.get().map(|s| s.agent));
    let defs = Memo::new(move |_| {
        let provider = agent.with(|a| a.as_ref().map(|a| a.provider.clone()))?;
        cfg.providers.with(|s| {
            s.as_ref()?
                .get("entries")?
                .as_array()?
                .iter()
                .find(|e| e.get("provider").and_then(Value::as_str) == Some(provider.as_str()))?
                .get("models")?
                .as_array()
                .cloned()
        })
    });
    let model = Memo::new(move |_| {
        agent.with(|a| {
            let a = a.as_ref()?;
            a.runtime_info
                .as_ref()
                .and_then(|r| r.get("model"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or(a.model.clone())
                .filter(|m| !m.is_empty())
        })
    });
    let model_chip = move || {
        let a = agent.get()?;
        let defs = defs.get().unwrap_or_default();
        let mut options = options_of(&defs);
        // No model set: the label is the provider's default model.
        let shown = model
            .get()
            .or_else(|| model_def(&defs, None).and_then(|d| opt_str(d, "id")))
            .unwrap_or_default();
        // A sandbox lists only what it may use.
        if !shown.is_empty()
            && !crate::state::guest::on()
            && !options.iter().any(|o| o.value == shown)
        {
            options.insert(0, SelectOption::new(shown.clone(), shown.clone()));
        }
        let id = a.id.clone();
        let group = crate::state::config::provider_label(&a.provider);
        // "Extended thinking": the same setting as the Thinking chip, when the model's levels
        // include an off to switch with.
        let def = model_def(&defs, model.get().as_deref());
        let thinking = def.and_then(|d| {
            let levels = options_of(d.get("thinkingOptions")?.as_array()?);
            let current = thinking_id(&a.raw, Some(d)).unwrap_or_default();
            ThinkingSwitch::new(
                &levels,
                opt_str(d, "defaultThinkingOptionId").as_deref(),
                Signal::stored(current),
                set_thinking(id.clone()),
            )
        });
        Some(view! {
            <ModelPicker
                groups=vec![(group, options)]
                value=shown
                placeholder="default model"
                chip=true
                thinking=thinking
                on_change=Callback::new(move |v: String| {
                    let Some(c) = client_or_toast() else { return };
                    let id = id.clone();
                    spawn_local(async move {
                        if let Err(e) = c.set_agent_model(&id, Some(&v)).await {
                            toast_err("Could not change model", e);
                        }
                    });
                })
            />
        })
    };
    let thinking_chip = move || {
        let a = agent.get()?;
        let defs = defs.get().unwrap_or_default();
        let def = model_def(&defs, model.get().as_deref());
        let levels = def?.get("thinkingOptions")?.as_array()?.clone();
        if levels.is_empty() {
            return None;
        }
        let current = thinking_id(&a.raw, def).unwrap_or_default();
        let id = a.id.clone();
        Some(view! {
            <Select
                options=options_of(&levels)
                value=current
                placeholder="thinking"
                chip=true
                on_change=set_thinking(id)
            />
        })
    };
    let mode_chip = move || {
        let a = agent.get()?;
        let modes = a.raw.get("availableModes")?.as_array()?.clone();
        if modes.is_empty() {
            return None;
        }
        let current = opt_str(&a.raw, "currentModeId").unwrap_or_default();
        let id = a.id.clone();
        let prefs = crate::state::get().prefs;
        let wt = crate::state::modes::in_worktree(&a.cwd);
        let options: Vec<SelectOption> = options_of(&modes)
            .into_iter()
            .filter(|o| {
                o.value == current || crate::state::modes::allowed(prefs, &o.value, &o.label, wt)
            })
            .collect();
        Some(view! {
            <Select
                options=options
                value=current
                chip=true
                on_change=Callback::new(move |v: String| {
                    let Some(c) = client_or_toast() else { return };
                    let id = id.clone();
                    spawn_local(async move {
                        if let Err(e) = c.set_agent_mode(&id, &v).await {
                            toast_err("Could not change mode", e);
                        }
                    });
                })
            />
        })
    };
    view! {
        <span class="composer-ctl">
            <span class="cc-k" data-k="model">{model_chip}</span>
            <span class="cc-k" data-k="thinking">{thinking_chip}</span>
            <span class="cc-k" data-k="mode">{mode_chip}</span>
        </span>
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn btw_asks_a_side_chat() {
        assert_eq!(side_question("/btw why that way?"), Some("why that way?"));
        assert_eq!(side_question("/btw"), Some(""));
        assert_eq!(side_question("/btwx"), None);
        assert_eq!(side_question("so /btw"), None);
    }

    #[test]
    fn quotes_each_line() {
        assert_eq!(super::quote_markdown(" a\n\nb \n"), "> a\n>\n> b\n\n");
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn model_def_falls_back_to_default() {
        let defs = vec![
            json!({"id":"a","aliases":["alpha"]}),
            json!({"id":"b","isDefault":true,"defaultThinkingOptionId":"hi"}),
        ];
        assert_eq!(model_def(&defs, Some("alpha")).unwrap()["id"], "a");
        assert_eq!(model_def(&defs, None).unwrap()["id"], "b");
        assert!(model_def(&defs, Some("zzz")).is_none());
        let def = model_def(&defs, None);
        assert_eq!(thinking_id(&json!({}), def).as_deref(), Some("hi"));
        assert_eq!(
            thinking_id(&json!({"thinkingOptionId":"lo"}), def).as_deref(),
            Some("lo")
        );
    }

    #[test]
    fn slash_matches_rank() {
        let c = |name: &str, desc: &str, skill: bool| Command {
            name: name.into(),
            description: desc.into(),
            argument_hint: None,
            skill,
        };
        let all = vec![
            c("review-pr", "", true),
            c("preview", "", false),
            c("reset", "clear the review", false),
            c("review", "", false),
        ];
        let names: Vec<_> = match_commands(&all, "rev")
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["review", "preview", "reset", "review-pr"]);
        assert!(match_commands(&all, "zzz").is_empty());
    }

    #[test]
    fn stash_and_shell_notes() {
        let s = Stash {
            text: "fix the bug\nmore".into(),
            atts: vec![],
        };
        assert_eq!(
            stash_note(&s),
            "Stashed “fix the bug” · back after you send · Ctrl+S to restore now"
        );
        let s = Stash {
            text: String::new(),
            atts: vec![Att {
                id: 1,
                name: "a.png".into(),
                size: 3,
                kind: AttKind::File(Value::Null),
            }],
        };
        assert!(stash_note(&s).starts_with("Stashed 1 attachment ·"));
        assert!(is_shell_escape("  !ls -la"));
        assert!(!is_shell_escape("! ls"));
        assert!(!is_shell_escape("hi !ls"));
    }

    #[test]
    fn attachments_dedupe_and_sizes() {
        let a = vec![Att {
            id: 1,
            name: "x.txt".into(),
            size: 10,
            kind: AttKind::File(Value::Null),
        }];
        assert!(is_dup(&a, "x.txt", 10));
        assert!(!is_dup(&a, "x.txt", 11));
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(12 * 1024 * 1024), "12 MB");
    }
}
