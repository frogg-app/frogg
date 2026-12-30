//! A tool call row (ui-next `ToolCall.tsx`): icon, verb, argument and meta on one line; opens to
//! its pane (command output, the file read, the edit's diff, search hits, a fetched page, a plan,
//! a subagent's log). Running calls carry a beam; a live settle draws the tick and sweeps once.

use frogg_render::markdown::{HostImage, ImageRoot, MAX_IMAGE_BYTES};
use frogg_render::{diff_texts, parse_unified, Code, DiffView, Markdown};
use leptos::prelude::*;
use serde_json::Value;

use super::item::{on_link, on_path, path_title};
use super::subwork::model::tool_status;
use super::subwork::{SpawnedElapsed, SpawnedLink, SubWork, TurnLive};
use crate::components::{Ico, Icon, StatusGlyph};
use crate::state::timeline::{self, Entry, Timeline};
use crate::state::{gist, Bucket};

/// Expanded output taller than this (px) is clamped behind "Show more".
const BODY_CAP: u32 = 320;
const PRE_MAX_CHARS: usize = 12_000;
const SWEEP_MS: u64 = 460;

fn s<'a>(d: &'a Value, k: &str) -> Option<&'a str> {
    d.get(k).and_then(Value::as_str)
}

fn n(d: &Value, k: &str) -> Option<i64> {
    d.get(k).and_then(Value::as_i64)
}

fn short(p: &str) -> String {
    let parts: Vec<&str> = p.rsplit('/').take(2).collect();
    parts.into_iter().rev().collect::<Vec<_>>().join("/")
}

/// Icon, verb, one-line argument and meta of the collapsed row.
pub struct Summary {
    pub ico: Ico,
    pub verb: String,
    pub arg: String,
    pub meta: Option<String>,
}

pub fn summary(name: &str, d: &Value) -> Summary {
    let sum = |ico, verb: &str, arg: String, meta: Option<String>| Summary {
        ico,
        verb: verb.to_owned(),
        arg,
        meta,
    };
    match s(d, "type").unwrap_or("") {
        // Named in plain words where a rule knows it; the command itself follows.
        "shell" => sum(
            Ico::SquareTerminal,
            s(d, "command")
                .and_then(gist::row)
                .as_deref()
                .unwrap_or("Run"),
            {
                let c = s(d, "command").unwrap_or("");
                super::cwd::split_cd(c).map_or_else(|| c.to_owned(), |(_, rest)| rest)
            },
            n(d, "exitCode")
                .filter(|c| *c != 0)
                .map(|c| format!("exit {c}")),
        ),
        "read" => sum(
            Ico::FileText,
            "Read",
            short(s(d, "filePath").unwrap_or("")),
            n(d, "limit").map(|l| format!("{l} lines")),
        ),
        "edit" => {
            let diff = s(d, "unifiedDiff").unwrap_or("");
            let add = diff
                .lines()
                .filter(|l| l.starts_with('+') && !l.starts_with("+++"))
                .count();
            let del = diff
                .lines()
                .filter(|l| l.starts_with('-') && !l.starts_with("---"))
                .count();
            sum(
                Ico::FilePen,
                "Edit",
                short(s(d, "filePath").unwrap_or("")),
                (!diff.is_empty()).then(|| format!("+{add} -{del}")),
            )
        }
        "write" => sum(
            Ico::FilePlus,
            "Write",
            short(s(d, "filePath").unwrap_or("")),
            None,
        ),
        "search" => {
            let verb = match s(d, "toolName") {
                Some("web_search") => "Web search",
                Some("glob") => "Glob",
                _ => "Grep",
            };
            let meta = n(d, "numMatches")
                .map(|m| format!("{m} hits"))
                .or_else(|| n(d, "numFiles").map(|f| format!("{f} files")));
            sum(
                Ico::Search,
                verb,
                format!("\"{}\"", s(d, "query").unwrap_or("")),
                meta,
            )
        }
        "fetch" => sum(
            Ico::Globe,
            "Fetch",
            s(d, "url").unwrap_or("").to_owned(),
            n(d, "code").map(|c| c.to_string()),
        ),
        "sub_agent" => Summary {
            ico: Ico::Bot,
            verb: s(d, "subAgentType").unwrap_or("Subagent").to_owned(),
            arg: s(d, "description").unwrap_or("").to_owned(),
            // Actions are a capped tail whose indexes keep counting, so the last index is the
            // total; an empty list (providers without a step feed) shows nothing.
            meta: d
                .get("actions")
                .and_then(Value::as_array)
                .and_then(|a| a.last())
                .map(|last| {
                    let total = last.get("index").and_then(Value::as_u64).unwrap_or(0);
                    format!("{total} steps")
                }),
        },
        "plan" => sum(
            Ico::ListChecks,
            "Plan",
            s(d, "text")
                .unwrap_or("")
                .lines()
                .next()
                .unwrap_or("")
                .to_owned(),
            None,
        ),
        "plain_text" if name == super::cwd::TASK_NOTICE => {
            let notice = super::cwd::notice(s(d, "label").unwrap_or("Background task"));
            let arg = super::cwd::split_cd(&notice.text).map_or(notice.text, |(_, rest)| rest);
            let ico = if notice.command {
                Ico::SquareTerminal
            } else {
                Ico::Wrench
            };
            let named = notice.command.then(|| gist::row(&arg)).flatten();
            let verb = named.map_or_else(|| "Background".into(), |n| format!("Background · {n}"));
            sum(ico, &verb, arg, notice.outcome)
        }
        "plain_text" => Summary {
            ico: Ico::Wrench,
            verb: s(d, "label").unwrap_or(name).to_owned(),
            // Task notifications repeat the label as the text: say it once.
            arg: s(d, "text")
                .unwrap_or("")
                .lines()
                .next()
                .filter(|t| Some(*t) != s(d, "label"))
                .unwrap_or("")
                .to_owned(),
            meta: None,
        },
        "worktree_setup" => sum(
            Ico::SquareTerminal,
            "Set up worktree",
            s(d, "branchName").unwrap_or("").to_owned(),
            d.get("commands")
                .and_then(Value::as_array)
                .map(|c| format!("{} commands", c.len())),
        ),
        _ => sum(Ico::Wrench, name, String::new(), None),
    }
}

/// Makes host files in markdown and image tool rows load through `host`'s daemon, relative paths
/// from the session's `cwd` (ui-next `ImageRoot`). Call once in the chat pane.
pub fn provide_image_root(host: String, cwd: Signal<Option<String>>) {
    let scope = host.clone();
    ImageRoot::provide(
        cwd,
        Signal::derive(move || scope.clone()),
        move |cwd, path| {
            let c = crate::state::get().conn.client_of(&host);
            Box::pin(async move {
                let c = c.ok_or_else(|| "Not connected".to_owned())?;
                let r = c
                    .read_file(&cwd, &path, Some(MAX_IMAGE_BYTES as u64))
                    .await
                    .map_err(|e| e.to_string())?;
                if r.size > MAX_IMAGE_BYTES as u64 {
                    return Err("Image too large to preview".into());
                }
                Ok((r.mime, r.bytes))
            })
        },
    );
}

/// A picture the agent looked at shows as the picture, not its bytes.
fn is_image_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".svg"]
        .iter()
        .any(|e| lower.ends_with(e))
}

fn pre(text: &str) -> AnyView {
    let text = if text.len() > PRE_MAX_CHARS {
        let mut cut = PRE_MAX_CHARS;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        format!("{}\n…", &text[..cut])
    } else {
        text.to_owned()
    };
    view! { <pre class="tool-pre">{text}</pre> }.into_any()
}

fn code(text: &str, file: &str) -> AnyView {
    let text = text.to_owned();
    let file = file.to_owned();
    view! { <div class="tool-code"><Code code=text lang=file /></div> }.into_any()
}

fn markdown(text: &str) -> AnyView {
    let text = text.to_owned();
    view! { <div class="tool-pad"><Markdown text=text on_link=on_link() on_path=on_path() path_title=path_title() /></div> }
        .into_any()
}

/// The whole of what was asked, which the row above cuts to one line.
fn asked(mark: &'static str, text: &str) -> AnyView {
    let text = text.trim().to_owned();
    view! {
        <div class="tool-cmd t-mono">
            {(!mark.is_empty()).then(|| view! { <span class="cyan2">{mark}</span> })}
            {text}
        </div>
    }
    .into_any()
}

fn note(text: impl Into<String>) -> AnyView {
    let text: String = text.into();
    view! { <div class="tool-note">{text}</div> }.into_any()
}

/// How far a call has got: what an empty result means depends on it.
#[derive(Clone, Copy, PartialEq)]
pub enum Stage {
    Running,
    Done,
    Failed,
}

/// The expanded pane for one tool detail: the whole request, then what came back or, while there
/// is nothing, why not. Never empty, so opening a call always shows something.
pub fn body(name: &str, d: &Value, stage: Stage) -> AnyView {
    let text = |k: &str| s(d, k).filter(|t| !t.trim().is_empty());
    let path = s(d, "filePath").unwrap_or("");
    // The error, if any, is shown above the pane.
    let nothing = |done: &str| match stage {
        Stage::Running => Some(note("Still running. Nothing back yet.")),
        Stage::Done => Some(note(done)),
        Stage::Failed => None,
    };
    let with = |head: AnyView, rest: Option<AnyView>| view! { {head} {rest} }.into_any();
    match s(d, "type").unwrap_or("") {
        "shell" => with(
            asked("$ ", text("command").unwrap_or("")),
            text("output")
                .map(pre)
                .or_else(|| nothing("Finished with no output.")),
        ),
        "read" if is_image_file(path) => {
            let src = path.to_owned();
            view! { <div class="tool-pad tool-img"><HostImage src=src alt="" /></div> }.into_any()
        }
        "read" | "write" => {
            let lines = n(d, "limit").map(|l| {
                let from = n(d, "offset").unwrap_or(1).max(1);
                format!(" · lines {from}–{}", from + l - 1)
            });
            with(
                asked("", &format!("{path}{}", lines.unwrap_or_default())),
                text("content")
                    .map(|c| code(c, path))
                    .or_else(|| nothing("The contents were not kept with this call.")),
            )
        }
        "edit" => {
            let change = match (text("unifiedDiff"), s(d, "oldString"), s(d, "newString")) {
                (Some(u), _, _) => Some(parse_unified(u)),
                (None, Some(o), Some(nw)) => Some(vec![diff_texts(o, nw, path, 3)]),
                _ => None,
            };
            let rest = match (change, text("newString")) {
                (Some(files), _) => Some(
                    view! { <div class="tool-diff"><DiffView files=files no_headers=true /></div> }
                        .into_any(),
                ),
                (None, Some(nw)) => Some(code(nw, path)),
                _ => nothing("The change was not kept with this call."),
            };
            with(asked("", path), rest)
        }
        "search" => {
            let links = d
                .get("webResults")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|r| {
                    format!(
                        "- [{}]({})",
                        s(r, "title").unwrap_or(""),
                        s(r, "url").unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let paths = d
                .get("filePaths")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n");
            let found = if let Some(c) = text("content") {
                Some(pre(c))
            } else if !links.is_empty() {
                Some(markdown(&links))
            } else if !paths.is_empty() {
                Some(pre(&paths))
            } else {
                match n(d, "numMatches").or_else(|| n(d, "numFiles")) {
                    Some(k) if k > 0 && stage == Stage::Done => Some(note(format!(
                        "{k} found. The list was not kept with this call."
                    ))),
                    _ => nothing("Nothing found."),
                }
            };
            with(asked("", text("query").unwrap_or("")), found)
        }
        "fetch" => {
            let ask = text("prompt").map(|p| format!("\n{p}")).unwrap_or_default();
            with(
                asked("", &format!("{}{ask}", s(d, "url").unwrap_or(""))),
                text("result")
                    .map(|r| markdown(&r.chars().take(4000).collect::<String>()))
                    .or_else(|| nothing("The page came back empty.")),
            )
        }
        "plan" => match text("text") {
            Some(t) => markdown(t),
            None => note("The plan is empty."),
        },
        "sub_agent" => {
            let steps = d
                .get("actions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|a| {
                    let tool = s(a, "toolName").unwrap_or("");
                    format!("{tool}  {}", s(a, "summary").unwrap_or(""))
                        .trim_end()
                        .to_owned()
                })
                .collect::<Vec<_>>()
                .join("\n");
            let log = text("log").map(str::to_owned);
            with(
                asked("", text("description").unwrap_or("Subagent")),
                log.or_else(|| (!steps.is_empty()).then_some(steps))
                    .map(|l| pre(&l))
                    .or_else(|| nothing("It left no log.")),
            )
        }
        "plain_text" => {
            let label = text("label");
            let more = text("text").filter(|t| Some(*t) != label);
            if name == super::cwd::TASK_NOTICE {
                let notice = super::cwd::notice(label.or(more).unwrap_or("Background task"));
                let how = notice.outcome.map_or_else(
                    || "Finished in the background.".to_owned(),
                    |o| format!("Ended in the background: {o}."),
                );
                let mark = if notice.command { "$ " } else { "" };
                let rest = more.filter(|_| label.is_some()).map(pre);
                return with(asked(mark, &notice.text), rest.or_else(|| Some(note(how))));
            }
            match (label, more) {
                (Some(l), Some(m)) => with(asked("", l), Some(pre(m))),
                (Some(t), None) | (None, Some(t)) => asked("", t),
                (None, None) => with(asked("", name), nothing("No details came with this call.")),
            }
        }
        "worktree_setup" => {
            let commands = d
                .get("commands")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|c| s(c, "command"))
                .collect::<Vec<_>>()
                .join("\n");
            with(
                asked("", s(d, "worktreePath").unwrap_or(name)),
                text("log")
                    .map(str::to_owned)
                    .or_else(|| (!commands.is_empty()).then_some(commands))
                    .map(|l| pre(&l))
                    .or_else(|| nothing("Nothing needed setting up.")),
            )
        }
        _ => {
            let show = |k: &str| {
                let v = d.get(k)?;
                let empty = match v {
                    Value::Null => true,
                    Value::String(t) => t.trim().is_empty(),
                    Value::Object(o) => o.is_empty(),
                    Value::Array(a) => a.is_empty(),
                    _ => false,
                };
                (!empty).then(|| match v {
                    Value::String(t) => t.clone(),
                    v => serde_json::to_string_pretty(v).unwrap_or_default(),
                })
            };
            with(
                asked("", &show("input").unwrap_or_else(|| name.to_owned())),
                show("output")
                    .map(|o| pre(&o))
                    .or_else(|| nothing("Finished with nothing to show.")),
            )
        }
    }
}

/// Where an opened call loads the rest of its output from (provided by `Chat`).
#[derive(Clone, Copy)]
pub struct OutputSource {
    pub host: StoredValue<String>,
    pub agent: StoredValue<String>,
    pub tl: StoredValue<Timeline>,
}

#[derive(Clone, Copy, PartialEq)]
enum Settle {
    None,
    Done,
    Failed,
}

#[component]
pub fn ToolCall(
    entry: ArcRwSignal<Entry>,
    /// The row's render id: looks up where its `cd` directory shows.
    #[prop(default = None)]
    uid: Option<u64>,
) -> impl IntoView {
    let cwd_ctx = use_context::<super::cwd::ToolCwd>();
    let cwd_show = Memo::new(move |_| {
        let (c, u) = (cwd_ctx?, uid?);
        c.map.with(|m| m.get(&u).cloned())
    });
    let ws = move || cwd_ctx.and_then(|c| c.workspace.get());
    let cwd_above = move || {
        cwd_show.get().map(|super::cwd::CwdShow::Above(d)| {
            view! {
                <div class="cwd-line"><super::cwd::CwdPath dir=d workspace=ws() /></div>
            }
        })
    };
    let open = RwSignal::new(false);
    // Settings → Chat: "Summary" keeps each call to its one-line row (no meta, no detail).
    let prefs = crate::state::get().prefs;
    let summary_only = move || prefs.text("toolCalls") == "summary";
    // A subagent call links to its live sub-work row (ticking run time, "Open subagent").
    let e = entry.clone();
    let sub_call = Memo::new(move |_| {
        e.with(|e| {
            e.item
                .get("detail")
                .filter(|d| s(d, "type") == Some("sub_agent"))
                .and_then(|_| e.str("callId"))
                .map(str::to_owned)
        })
    });
    // Claude leaves a Task call "running" in the timeline after its subagent settles; the
    // subagent track knows better.
    // Once the owning agent stops working, anything still "running" is over.
    let work = use_context::<SubWork>();
    let turn = use_context::<TurnLive>();
    let e = entry.clone();
    let status = Memo::new(move |_| {
        let raw = e.with(|e| e.str("status").unwrap_or("running").to_owned());
        if raw != "running" {
            return raw;
        }
        let sub = sub_call
            .get()
            .and_then(|c| work.and_then(|w| w.spawned(&c)))
            .map(|sub| sub.status);
        let live = turn.and_then(|t| t.0.get());
        tool_status(&raw, sub, live).to_owned()
    });
    let e = entry.clone();
    let head = Memo::new(move |_| {
        e.with(|e| {
            let d = e.item.get("detail").cloned().unwrap_or(Value::Null);
            let sm = summary(e.str("name").unwrap_or("tool"), &d);
            (sm.ico, sm.verb, sm.arg, sm.meta)
        })
    });
    let e = entry.clone();
    let child = Memo::new(move |_| {
        e.with(|e| {
            e.item
                .get("detail")
                .filter(|d| s(d, "type") == Some("sub_agent"))
                .and_then(|d| s(d, "childSessionId"))
                .map(str::to_owned)
        })
    });
    // Plays once on a live running → completed/failed transition, never on mount.
    let settle = RwSignal::new(Settle::None);
    Effect::new(move |prev: Option<String>| {
        let now = status.get();
        if prev.as_deref() == Some("running") && (now == "completed" || now == "failed") {
            settle.set(if now == "failed" {
                Settle::Failed
            } else {
                Settle::Done
            });
            set_timeout(
                move || {
                    let _ = settle.try_set(Settle::None);
                },
                std::time::Duration::from_millis(SWEEP_MS),
            );
        }
        now
    });
    let failed = move || status.get() == "failed";
    let running = move || status.get() == "running";
    let box_class = move || {
        format!(
            "tool m-enter{}{}{}",
            if failed() { " failed" } else { "" },
            match settle.get() {
                Settle::Done => " settle-done",
                Settle::Failed => " settle-fail",
                Settle::None => "",
            },
            if open.get() { " open" } else { "" },
        )
    };
    // The pane rebuilds only when the detail or error changes, not on every streamed update.
    let e = entry.clone();
    let detail =
        Memo::new(move |_| e.with(|e| e.item.get("detail").cloned().unwrap_or(Value::Null)));
    let e = entry.clone();
    let error = Memo::new(move |_| {
        e.with(|e| {
            (e.str("status") == Some("failed"))
                .then(|| e.item.get("error").cloned())
                .flatten()
                .filter(|x| !x.is_null())
                .map(|x| match x {
                    Value::String(s) => s,
                    other => other.to_string(),
                })
        })
    });
    let e = entry.clone();
    let name = Memo::new(move |_| e.with(|e| e.str("name").unwrap_or("tool").to_owned()));
    let stage = Memo::new(move |_| match status.get().as_str() {
        "running" => Stage::Running,
        "failed" => Stage::Failed,
        _ => Stage::Done,
    });
    // Long output arrives as its first lines; opening the call loads the rest.
    let e = entry.clone();
    let omitted = Memo::new(move |_| e.with(|e| timeline::output_omitted(&e.item)));
    let source = use_context::<OutputSource>();
    let load_error = RwSignal::new(None::<String>);
    let e = entry.clone();
    let load = Callback::new(move |()| {
        let Some(src) = source else { return };
        let Some(call) = e.with_untracked(|e| e.str("callId").map(str::to_owned)) else {
            return;
        };
        let (host, agent, tl) = (
            src.host.get_value(),
            src.agent.get_value(),
            src.tl.get_value(),
        );
        load_error.set(None);
        leptos::task::spawn_local(async move {
            let res = match crate::state::get().conn.client_of(&host) {
                Some(c) => timeline::load_output(&c, &tl, &agent, &call).await,
                None => Err("Not connected".to_owned()),
            };
            if let Err(e) = res {
                let _ = load_error.try_set(Some(e));
            }
        });
    });
    Effect::new(move |_| {
        if open.get() && omitted.get() {
            load.run(());
        }
    });
    let rest = move || {
        omitted.get().then(|| {
            match load_error.get() {
                Some(m) => view! {
                    <div class="tool-rest t-mono">
                        {format!("Could not load the rest: {m}")}
                        <button class="tool-link" on:click=move |_| load.run(())>"Try again"</button>
                    </div>
                }
                .into_any(),
                None => view! {
                    <div class="tool-rest t-mono m-shimmer-text" aria-busy="true">"Loading the rest…"</div>
                }
                .into_any(),
            }
        })
    };
    let pane = move || {
        view! {
            {move || error.get().map(|m| view! { <div class="tool-err t-mono">{m}</div> })}
            <Clamp>{move || detail.with(|d| name.with(|n| body(n, d, stage.get())))}</Clamp>
            {rest}
        }
    };
    let ui = crate::state::get().ui;
    let timestamp = Memo::new(move |_| entry.with(|e| e.timestamp.clone()));
    view! {
        {cwd_above}
        <div class=box_class>
            <Show when=running>
                <span class="tool-beam"></span>
            </Show>
            <span class="tool-sweep"></span>
            <button
                class="tool-row"
                class:summary=summary_only
                aria-expanded=move || (open.get() && !summary_only()).to_string()
                on:click=move |_| if !summary_only() { open.update(|o| *o = !*o) }
            >
                <Icon ico=Signal::derive(move || head.get().0) size=14.0 class="tool-ico" />
                <span class="tool-verb">{move || head.get().1}</span>
                <span class="tool-arg">{move || head.get().2}</span>
                {move || head.get().3.filter(|_| !summary_only()).map(|m| view! { <span class="tool-meta t-mono">{m}</span> })}
                <super::sender::StepTime iso=timestamp />
                {move || sub_call.get().map(|c| view! { <SpawnedElapsed call_id=c /> })}
                {move || {
                    if running() {
                        view! { <StatusGlyph bucket=Bucket::Working size=7.0 /> }.into_any()
                    } else {
                        let live = settle.get() != Settle::None;
                        view! {
                            <span class="tool-done" class:live=live class:fail=failed()>
                                <Icon
                                    ico=if failed() { Ico::X } else { Ico::Check }
                                    size=13.0
                                    stroke=2.0
                                />
                            </span>
                        }
                        .into_any()
                    }
                }}
                <Show when=move || !summary_only()>
                    <Icon ico=Ico::ChevronRight size=13.0 class="tool-chev" />
                </Show>
            </button>
            <Show when=move || open.get() && !summary_only()>
                <div class="tool-body">
                    {pane}
                    {move || sub_call.get().map(|c| view! { <SpawnedLink call_id=c /> })}
                    {move || child.get().map(|id| view! {
                        <button class="tool-link" on:click=move |_| ui.select(Some(id.clone()))>
                            <Icon ico=Ico::ArrowUpRight size=12.0 />
                            "Open the subagent's session"
                        </button>
                    })}
                </div>
            </Show>
        </div>
    }
}

/// Content only this much taller than the cap shows in full: a toggle for a few lines is noise.
const CLAMP_SLACK: i32 = 64;

/// A see more / see less glide: quick for short reveals, capped for huge ones.
fn clamp_ms(dist: i32) -> i32 {
    (200.0 + f64::from(dist.abs()) / 8.0).min(420.0).round() as i32
}

/// Caps tall content at `BODY_CAP` with a fade and a "Show more" bar (ui-next `chat/Clamp.tsx`).
/// The height glides open to the full content and back; a ResizeObserver remeasures as the
/// content grows (streamed output, images loading). Content that fits renders as is.
#[component]
pub fn Clamp(children: Children) -> impl IntoView {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast;
    let cap = BODY_CAP as i32;
    let open = RwSignal::new(false);
    let full = RwSignal::new(0i32);
    // Animate only after the first measure: the initial layout is instant.
    let placed = RwSignal::new(false);
    let el = NodeRef::<leptos::html::Div>::new();
    let observer = StoredValue::new_local(None::<(web_sys::ResizeObserver, Closure<dyn FnMut()>)>);
    Effect::new(move |_| {
        let Some(d) = el.get() else { return };
        let d2 = d.clone();
        let cb = Closure::<dyn FnMut()>::new(move || {
            let h = d2.offset_height();
            if full.try_get_untracked() != Some(h) {
                let _ = full.try_set(h);
            }
        });
        if let Ok(ro) = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref()) {
            ro.observe(&d);
            observer.set_value(Some((ro, cb)));
        }
        full.set(d.offset_height());
        request_animation_frame(move || {
            let _ = placed.try_set(true);
        });
    });
    on_cleanup(move || {
        if let Some((ro, _)) = observer.try_update_value(Option::take).flatten() {
            ro.disconnect();
        }
    });
    let clamps = move || full.get() > cap + CLAMP_SLACK;
    let style = move || {
        let f = full.get();
        if !clamps() {
            return "height:auto".to_owned();
        }
        let to = if open.get() { f } else { cap };
        if placed.get() {
            format!(
                "height:{to}px;transition:height {ms}ms var(--ease)",
                ms = clamp_ms(f - cap)
            )
        } else {
            format!("height:{to}px")
        }
    };
    view! {
        <div class="clamp" class:open=move || open.get()>
            <div class="clamp-clip" style=style>
                <div class="clamp-inner" node_ref=el>{children()}</div>
                <Show when=clamps>
                    <div class="clamp-veil" aria-hidden="true"></div>
                </Show>
            </div>
            <Show when=clamps>
                <button
                    class="clamp-more"
                    aria-expanded=move || open.get().to_string()
                    on:click=move |_| open.update(|m| *m = !*m)
                >
                    <Icon ico=Ico::ChevronDown size=13.0 class="clamp-chev" />
                    <span>{move || if open.get() { "Show less" } else { "Show more" }}</span>
                </button>
            </Show>
        </div>
    }
}
