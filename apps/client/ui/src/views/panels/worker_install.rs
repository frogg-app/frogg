//! "Install on this PC" in the Frogg Workers plugin's Add a computer panel: the desktop app on
//! Windows only. This is the app's own button, not something a plugin can draw or press, and the
//! shell confirms it in a native dialog (src-tauri/src/worker_install.rs).

use leptos::prelude::*;

use crate::components::{Button, ButtonKind};
use crate::i18n::{t, t_with};
use crate::native::worker::{worker, WorkerInstall};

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
        Some("missing") => t_with("plg.worker.e.missing", &[("version", &s.version)]),
        Some("download") => t("plg.worker.e.download").to_owned(),
        Some("untrusted") => t("plg.worker.e.untrusted").to_owned(),
        Some("running") => t("plg.worker.e.running").to_owned(),
        _ => t("plg.worker.e.failed").to_owned(),
    }
}

fn label(s: &WorkerInstall) -> &'static str {
    match (s.installed, s.outdated) {
        (true, true) => "plg.worker.update",
        (true, false) => "plg.worker.pair",
        _ => "plg.worker.install",
    }
}

/// Nothing where the app can't install the worker.
#[component]
pub(super) fn InstallWorker(link: String) -> impl IntoView {
    let w = worker()?;
    let mine = link.clone();
    // Another host's outcome isn't this one's, but only one install runs at a time.
    let state = Memo::new(move |_| {
        let s = w.state.get();
        let ours = w.link.with(|l| l.as_deref() == Some(&mine));
        if ours || s.busy() {
            s
        } else {
            WorkerInstall {
                status: if s.status == "unavailable" {
                    s.status
                } else {
                    "idle".into()
                },
                installed: s.installed,
                outdated: s.outdated,
                ..Default::default()
            }
        }
    });
    let status = Memo::new(move |_| state.with(|s| s.status.clone()));
    let note = move || match status.get().as_str() {
        "confirming" => t("plg.worker.confirm").to_owned(),
        "downloading" => t_with(
            "plg.worker.downloading",
            &[("percent", &format!("{:.0}", state.get().percent.floor()))],
        ),
        "installing" => t("plg.worker.installing").to_owned(),
        "done" => t("plg.worker.done").to_owned(),
        _ if state.with(|s| s.installed && s.outdated) => t("plg.worker.note_update").to_owned(),
        _ => t("plg.worker.note").to_owned(),
    };
    Some(view! {
        <Show when=move || status.get() != "unavailable">
            <div class="pl-worker">
                <div class="pl-worker-row">
                    <Button
                        kind=ButtonKind::Primary
                        label=Signal::derive(move || t(state.with(label)).to_owned())
                        busy=Signal::derive(move || state.with(WorkerInstall::busy))
                        on_press=Callback::new({
                            let link = link.clone();
                            move |()| w.install(link.clone())
                        })
                    />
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
