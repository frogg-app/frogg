//! The "Report bug" sheet (modelled on VS Code's issue reporter): a type, a title, what
//! happened and the steps, plus diagnostic blocks the reporter can include or leave out, each
//! with a preview of exactly what is sent. The daemon forwards it to its configured
//! destination (`daemon.bug_report.submit`); shown only when the host advertises
//! `server_info.features.bugReport`.

use leptos::prelude::*;
use serde_json::{json, Value};

use crate::components::{Button, ButtonKind, Checkbox, Ico, Icon, Seg, Sheet, TextInput};
use crate::shell::toast::{Toast, ToastKind};
use crate::state::config;

/// Whether the active host takes bug reports (reactive).
pub fn available() -> bool {
    config::feature("bugReport") == Some(true)
}

#[derive(Clone)]
struct Block {
    id: &'static str,
    label: &'static str,
    text: String,
}

fn versions(daemon: Option<String>) -> String {
    let mut lines = vec![format!("App (UI): {}", env!("CARGO_PKG_VERSION"))];
    lines.push(format!(
        "Daemon: {}",
        daemon.unwrap_or_else(|| "unknown".into())
    ));
    lines.join("\n")
}

fn system(desktop: Option<&crate::native::desktop::DesktopInfo>) -> String {
    let w = web_sys::window();
    let ua = w
        .as_ref()
        .and_then(|w| w.navigator().user_agent().ok())
        .unwrap_or_default();
    let lang = w
        .as_ref()
        .and_then(|w| w.navigator().language())
        .unwrap_or_default();
    let screen = w.as_ref().map(|w| {
        let px =
            |v: Result<wasm_bindgen::JsValue, _>| v.ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
        format!(
            "{}x{} @{}x",
            px(w.inner_width()),
            px(w.inner_height()),
            w.device_pixel_ratio()
        )
    });
    let mut lines = vec![format!("Platform: {:?}", crate::native::platform())];
    if let Some(i) = desktop {
        lines.push(format!("Shell version: {}", i.version));
        lines.push(format!("OS: {} {} ({})", i.os, i.os_version, i.arch));
        lines.push(format!("Webview: {}", i.webview));
    }
    lines.push(format!("Locale: {lang}"));
    if let Some(s) = screen {
        lines.push(format!("Window: {s}"));
    }
    lines.push(format!("User agent: {ua}"));
    lines.join("\n")
}

fn connection() -> String {
    let app = crate::state::get();
    let link = app.conn.active_link_untracked();
    let host = app
        .hosts
        .active_id
        .get_untracked()
        .and_then(|id| app.hosts.find_untracked(&id));
    let mut lines = vec![format!(
        "Host: {}",
        link.server_name
            .or_else(|| host.as_ref().map(|h| h.name.clone()))
            .unwrap_or_else(|| "unknown".into())
    )];
    if let Some(h) = host.as_ref() {
        let via = if h.relay.is_some() { "relay" } else { "direct" };
        lines.push(format!("Endpoint: {} ({via})", h.endpoint));
    }
    if let Some(id) = link.server_id {
        lines.push(format!("Server id: {id}"));
    }
    lines.push(format!(
        "Link: {:?}, reconnects {}",
        link.conn, link.attempt
    ));
    lines.join("\n")
}

fn blocks(desktop: Option<&crate::native::desktop::DesktopInfo>) -> Vec<Block> {
    let link = crate::state::get().conn.active_link_untracked();
    let mut out = vec![
        Block {
            id: "versions",
            label: "Versions",
            text: versions(link.version),
        },
        Block {
            id: "system",
            label: "System",
            text: system(desktop),
        },
        Block {
            id: "connection",
            label: "Connection",
            text: connection(),
        },
    ];
    let errors = crate::shell::toast::recent_errors();
    if !errors.is_empty() {
        out.push(Block {
            id: "errors",
            label: "Recent errors",
            text: errors.join("\n"),
        });
    }
    if let Some(log) = desktop.and_then(|d| d.log_file.clone()) {
        out.push(Block {
            id: "logs",
            label: "Log location",
            text: log,
        });
    }
    out
}

/// The report sheet. `open` toggles it.
#[component]
pub fn BugReportSheet(open: RwSignal<bool>) -> impl IntoView {
    let kind = RwSignal::new("bug".to_string());
    let title = RwSignal::new(String::new());
    let desc = RwSignal::new(String::new());
    let steps = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let desktop = RwSignal::new(None::<crate::native::desktop::DesktopInfo>);
    let diag = RwSignal::new(Vec::<Block>::new());
    let off = RwSignal::new(Vec::<&'static str>::new());
    let expanded = RwSignal::new(None::<&'static str>);

    // Collect fresh diagnostics each time it opens.
    Effect::new(move |_| {
        if !open.get() {
            return;
        }
        error.set(None);
        diag.set(blocks(desktop.get_untracked().as_ref()));
        if crate::native::desktop::is_desktop() && desktop.get_untracked().is_none() {
            leptos::task::spawn_local(async move {
                if let Ok(i) = crate::native::desktop::info().await {
                    let _ = diag.try_set(blocks(Some(&i)));
                    let _ = desktop.try_set(Some(i));
                }
            });
        }
    });

    let close = Callback::new(move |_| open.set(false));
    let submit = Callback::new(move |_| {
        if busy.get_untracked() || title.get_untracked().trim().is_empty() {
            return;
        }
        let Ok(client) = config::need() else {
            error.set(Some("Host offline. Reconnect first.".into()));
            return;
        };
        let skip = off.get_untracked();
        let diagnostics: Vec<Value> = diag
            .get_untracked()
            .into_iter()
            .filter(|b| !skip.contains(&b.id))
            .map(|b| json!({ "label": b.label, "text": b.text }))
            .collect();
        let k = kind.get_untracked();
        let fields = json!({
            "kind": k,
            "title": title.get_untracked().trim(),
            "description": desc.get_untracked().trim(),
            "steps": if k == "feature" { String::new() } else { steps.get_untracked().trim().to_owned() },
            "diagnostics": diagnostics,
        });
        busy.set(true);
        error.set(None);
        leptos::task::spawn_local(async move {
            let r = config::call(
                &client,
                "daemon.bug_report.submit.request",
                fields,
                "daemon.bug_report.submit.response",
                Some(30_000),
            )
            .await;
            let _ = busy.try_set(false);
            match r {
                Ok(v) => {
                    let url = v.get("url").and_then(Value::as_str).map(str::to_owned);
                    let mut t = Toast::new(ToastKind::Ok, "Report sent. Thanks!");
                    if let Some(u) = url {
                        t = t.action("Open", move || crate::native::open_external(&u));
                    }
                    crate::state::get().toasts.push(t);
                    title.set(String::new());
                    desc.set(String::new());
                    steps.set(String::new());
                    open.set(false);
                }
                Err(e) => {
                    let _ = error.try_set(Some(e));
                }
            }
        });
    });

    let row = move |b: Block| {
        let id = b.id;
        let on = Signal::derive(move || !off.get().contains(&id));
        let shown = Signal::derive(move || expanded.get() == Some(id));
        let toggle = Callback::new(move |v: bool| {
            off.update(|o| {
                o.retain(|x| *x != id);
                if !v {
                    o.push(id);
                }
            })
        });
        view! {
            <div class="br-diag" class:off=move || !on.get()>
                <div class="br-diag-head">
                    <Checkbox checked=on on_change=toggle aria_label=format!("Include {}", b.label) />
                    <button
                        type="button"
                        class="br-diag-toggle"
                        aria-expanded=move || shown.get().to_string()
                        on:click=move |_| expanded.update(|e| *e = if *e == Some(id) { None } else { Some(id) })
                    >
                        <span class="br-diag-label">{b.label}</span>
                        <span class="br-diag-meta t-mono">{format!("{} lines", b.text.lines().count())}</span>
                        <span class="br-chev" class:open=move || shown.get()>
                            <Icon ico=Ico::ChevronRight size=13.0 />
                        </span>
                    </button>
                </div>
                <Show when=move || shown.get()>
                    <pre class="br-preview t-mono">{b.text.clone()}</pre>
                </Show>
            </div>
        }
    };

    view! {
        <Sheet open=open on_close=close title="Report a problem".to_string() width=540.0>
            <div class="br-form">
                <Seg
                    options=vec![
                        ("bug".into(), "Bug".into()),
                        ("feature".into(), "Feature".into()),
                        ("performance".into(), "Performance".into()),
                    ]
                    value=Signal::derive(move || kind.get())
                    on_change=Callback::new(move |v| kind.set(v))
                    class="br-kind"
                />
                <span class="t-label">"Title"</span>
                <TextInput value=title placeholder="A short summary" autofocus=true />
                <span class="t-label">{move || if kind.get() == "feature" { "What would help" } else { "What happened" }}</span>
                <textarea
                    class="br-area"
                    placeholder=move || if kind.get() == "feature" { "Describe the idea and the problem it solves" } else { "What you expected, and what happened instead" }
                    prop:value=move || desc.get()
                    on:input=move |e| desc.set(event_target_value(&e))
                ></textarea>
                <Show when=move || kind.get() != "feature">
                    <span class="t-label">"Steps to reproduce"</span>
                    <textarea
                        class="br-area short"
                        placeholder="1. Open …\n2. Click …"
                        prop:value=move || steps.get()
                        on:input=move |e| steps.set(event_target_value(&e))
                    ></textarea>
                </Show>
                <span class="t-label">"Include"</span>
                <div class="br-diags">
                    {move || diag.get().into_iter().map(row).collect_view()}
                </div>
                {move || error.get().map(|e| view! { <span class="br-error t-mono">{e}</span> })}
                <div class="br-actions">
                    <Button label="Cancel" on_press=close />
                    <Button
                        kind=ButtonKind::Primary
                        label="Send report"
                        busy=busy
                        disabled=Signal::derive(move || title.get().trim().is_empty())
                        on_press=submit
                    />
                </div>
            </div>
        </Sheet>
    }
}
