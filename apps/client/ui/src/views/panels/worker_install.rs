//! "Install on this PC" in the Frogg Workers plugin's Add a computer panel: the desktop app on
//! Windows and Linux. This is the app's own button, not something a plugin can draw or press, and the
//! shell confirms it in a native dialog (src-tauri/src/worker_install.rs).

use leptos::prelude::*;

use crate::components::{Button, ButtonKind, Ico, Icon};
use crate::i18n::{t, t_with};
use crate::native::worker::{worker, WorkerInstall};
use crate::native::{platform, Platform};

/// The pairing link in the panel's text, when `plugin_id` and `panel` are the ones that show it.
pub(super) fn pairing_link(plugin_id: &str, panel: &str, markdown: &str) -> Option<String> {
    if (plugin_id, panel) != ("frogg.workers", "add") {
        return None;
    }
    let rest = &markdown[markdown.find("frogg-worker://")?..];
    let end = rest
        .find(|c: char| c.is_whitespace() || "`)<>\"'".contains(c))
        .unwrap_or(rest.len());
    Some(rest[..end].to_owned())
}

fn error_text(s: &WorkerInstall) -> String {
    match s.code.as_deref() {
        Some("link") => t("plg.worker.e.link").to_owned(),
        Some("missing") => t("plg.worker.e.missing").to_owned(),
        Some("download") => t("plg.worker.e.download").to_owned(),
        Some("untrusted") => t("plg.worker.e.untrusted").to_owned(),
        Some("running") => t("plg.worker.e.running").to_owned(),
        _ => t("plg.worker.e.failed").to_owned(),
    }
}

fn done_note(s: &WorkerInstall) -> String {
    match &s.detail {
        Some(code) => t_with("plg.worker.done_code", &[("code", code)]),
        // Only on Windows does the worker have an icon that shows it.
        None if platform() == Platform::Linux => t("plg.worker.done_linux").to_owned(),
        None => t("plg.worker.done").to_owned(),
    }
}

/// How the worker on this PC stands with the host in the panel, which decides what is offered.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stand {
    Install,
    Update,
    Pair,
    Start,
    /// Paired and running: nothing to do.
    Ready,
}

fn paired(s: &WorkerInstall, link: &str) -> bool {
    s.paired.is_some() && s.paired.as_deref() == link.rsplit('/').next()
}

fn stand(s: &WorkerInstall, link: &str) -> Stand {
    match () {
        _ if !s.installed && !s.running => Stand::Install,
        _ if s.outdated => Stand::Update,
        _ if !paired(s, link) => Stand::Pair,
        _ if !s.running => Stand::Start,
        _ => Stand::Ready,
    }
}

fn label(stand: Stand) -> &'static str {
    match stand {
        Stand::Install => "plg.worker.install",
        Stand::Update => "plg.worker.update",
        Stand::Pair => "plg.worker.pair",
        Stand::Start | Stand::Ready => "plg.worker.start",
    }
}

fn stand_note(s: &WorkerInstall, link: &str) -> String {
    match stand(s, link) {
        Stand::Install => t("plg.worker.note").to_owned(),
        // It leaves its host for this one, so its pairing doesn't stay.
        Stand::Update if !paired(s, link) => t("plg.worker.note").to_owned(),
        Stand::Update => t_with(
            "plg.worker.note_update",
            &[
                ("have", s.have.as_deref().unwrap_or("?")),
                ("version", &s.version),
            ],
        ),
        Stand::Pair => t("plg.worker.note_pair").to_owned(),
        Stand::Start => t("plg.worker.note_start").to_owned(),
        Stand::Ready => t_with(
            "plg.worker.note_ready",
            &[("have", s.have.as_deref().unwrap_or_default())],
        ),
    }
}

/// Nothing where the app can't install the worker.
#[component]
pub(super) fn InstallWorker(link: String) -> impl IntoView {
    let w = worker()?;
    w.refresh();
    let mine = link.clone();
    // Another host's outcome isn't this one's, but only one install runs at a time.
    let state = Memo::new(move |_| {
        let s = w.state.get();
        let ours = w.link.with(|l| l.as_deref() == Some(&mine));
        if ours || s.busy() {
            s
        } else {
            let status = match s.status.as_str() {
                "unavailable" => s.status,
                _ => "idle".into(),
            };
            WorkerInstall {
                status,
                percent: 0.0,
                code: None,
                detail: None,
                ..s
            }
        }
    });
    let status = Memo::new(move |_| state.with(|s| s.status.clone()));
    let to = link.clone();
    let stands = Memo::new(move |_| state.with(|s| stand(s, &to)));
    // While an install runs, its button stays, whatever is true by then.
    let ready = Memo::new(move |_| {
        stands.get() == Stand::Ready && !state.with(|s| s.busy() || s.status == "error")
    });
    let noted = link.clone();
    let note = Memo::new(move |_| match status.get().as_str() {
        "confirming" => t("plg.worker.confirm").to_owned(),
        "downloading" => t_with(
            "plg.worker.downloading",
            &[("percent", &format!("{:.0}", state.get().percent.floor()))],
        ),
        "installing" => t("plg.worker.installing").to_owned(),
        "done" => done_note(&state.get()),
        _ => state.with(|s| stand_note(s, &noted)),
    });
    Some(view! {
        <Show when=move || status.get() != "unavailable">
            <div class="pl-worker">
                <div class="pl-worker-row">
                    {
                        let link = link.clone();
                        move || {
                            if ready.get() {
                                let text = if state.with(|s| s.checked) {
                                    "plg.worker.current"
                                } else {
                                    "plg.worker.paired"
                                };
                                return view! {
                                    <span class="pl-worker-ok">
                                        <Icon ico=Ico::Check size=14.0 />
                                        {t(text)}
                                    </span>
                                }
                                .into_any();
                            }
                            let link = link.clone();
                            view! {
                                <Button
                                    kind=ButtonKind::Primary
                                    label=Signal::derive(move || t(label(stands.get())).to_owned())
                                    busy=Signal::derive(move || state.with(WorkerInstall::busy))
                                    on_press=Callback::new(move |()| w.install(link.clone()))
                                />
                            }
                            .into_any()
                        }
                    }
                    <span class="pl-worker-note" role="status">{note}</span>
                </div>
                <Show when=move || status.get() == "downloading">
                    <div class="upd-bar" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow=move || format!("{:.0}", state.get().percent)>
                        <div style=move || format!("width:{}%", state.get().percent)></div>
                    </div>
                </Show>
                {move || (status.get() == "error").then(|| {
                    let s = state.get();
                    let detail = s.detail.clone().filter(|d| !d.is_empty());
                    view! {
                        <div class="pl-worker-error" role="alert">
                            <span class="pn-error-inline">{error_text(&s)}</span>
                            {detail.map(|d| view! { <span class="faint t-mono">{d}</span> })}
                        </div>
                    }
                })}
            </div>
        </Show>
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_what_the_worker_here_needs() {
        let link = "frogg-worker://10.0.0.2:6970/abc";
        let ready = WorkerInstall {
            installed: true,
            running: true,
            paired: Some("abc".into()),
            ..Default::default()
        };
        let with = |f: fn(&mut WorkerInstall)| {
            let mut s = ready.clone();
            f(&mut s);
            stand(&s, link)
        };
        assert_eq!(stand(&WorkerInstall::default(), link), Stand::Install);
        assert_eq!(with(|_| {}), Stand::Ready);
        assert_eq!(with(|s| s.installed = false), Stand::Ready, "run by hand");
        assert_eq!(with(|s| s.outdated = true), Stand::Update);
        assert_eq!(with(|s| s.running = false), Stand::Start);
        assert_eq!(with(|s| s.paired = None), Stand::Pair);
        assert_eq!(with(|s| s.paired = Some("other".into())), Stand::Pair);
    }

    #[test]
    fn finds_the_link_only_in_the_workers_panel() {
        let md = "2. Paste it:\n\n```\nfrogg-worker://10.0.0.2:6970/abc\n```\n\n3. Approve";
        let link = Some("frogg-worker://10.0.0.2:6970/abc".to_owned());
        assert_eq!(pairing_link("frogg.workers", "add", md), link);
        assert_eq!(pairing_link("frogg.workers", "workers", md), None);
        assert_eq!(pairing_link("acme.workers", "add", md), None);
        assert_eq!(pairing_link("frogg.workers", "add", "Not running"), None);
        let inline = "Use `frogg-worker://h:1/k` now";
        let link = pairing_link("frogg.workers", "add", inline);
        assert_eq!(link.as_deref(), Some("frogg-worker://h:1/k"));
    }
}
