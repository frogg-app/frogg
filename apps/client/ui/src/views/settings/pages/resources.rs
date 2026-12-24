//! Host › Resources & storage (ui-next `ResourcesStorage.tsx`): live CPU, memory, disk and
//! uptime, and storage alerts. Owned storage and per-category clean live in the Storage tool's
//! Clean up tab (`views/panels/storage_clean.rs`); this page links there.

use frogg_client_core::DaemonClient;
use leptos::prelude::*;
use serde_json::{json, Value};

use crate::components::Button;
use crate::state::config::{self, fmt_bytes, fmt_uptime, ns, s};
use crate::views::panels::hosts::usage;
use crate::views::settings::kit::*;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

fn pct(used: f64, total: f64) -> Option<f64> {
    (total > 0.0).then(|| used / total * 100.0)
}

fn num(v: &Value, p: &str) -> f64 {
    v.pointer(p).and_then(Value::as_f64).unwrap_or(0.0)
}

#[component]
pub fn ResourcesStorage() -> impl IntoView {
    let supported = config::feature_untracked("hostResources");
    let enabled = Signal::derive(move || supported != Some(false));
    let metrics = config::use_rpc(
        |c: DaemonClient| async move { ns(&c, "daemon.host.get_metrics.request", json!({})).await },
        enabled,
        Some(5000),
    );
    if supported == Some(false) {
        return view! {
            <div class="set-muted" style="margin-bottom:20px">"This daemon is too old to report resources. Update it first."</div>
            <RunningProcesses />
        }
        .into_any();
    }
    view! {
        <Section title="Now">
            <RpcStatus rpc=metrics what="host metrics">
                {move || metrics.data.get().and_then(|d| d.get("metrics").filter(|m| m.is_object()).cloned()).map(|m| {
                    let model = s(&m["cpu"], "model");
                    let cpu_hint = format!("{} cores{}", num(&m, "/cpu/cores"), if model.is_empty() { String::new() } else { format!(" · {model}") });
                    let cpu = m.pointer("/cpu/usagePercent").and_then(Value::as_f64);
                    let mem = pct(num(&m, "/memory/usedBytes"), num(&m, "/memory/totalBytes"));
                    let mem_hint = format!("{} / {}", fmt_bytes(num(&m, "/memory/usedBytes")), fmt_bytes(num(&m, "/memory/totalBytes")));
                    let disk = m.get("disk").filter(|d| d.is_object()).map(|d| {
                        let hint = format!("{} / {} · {}", fmt_bytes(num(d, "/usedBytes")), fmt_bytes(num(d, "/totalBytes")), s(d, "path"));
                        let p = pct(num(d, "/usedBytes"), num(d, "/totalBytes"));
                        view! { <Row label="Disk" hint=hint><Meter pct=p /></Row> }
                    });
                    let up_hint = format!("Daemon {} · {} resident", fmt_uptime(num(&m, "/daemon/uptimeSeconds") as u64), fmt_bytes(num(&m, "/daemon/rssBytes")));
                    let up = format!("{} · daemon pid {}", fmt_uptime(num(&m, "/uptimeSeconds") as u64), num(&m, "/daemon/pid"));
                    view! {
                        <Row label="CPU" hint=cpu_hint><Meter pct=cpu /></Row>
                        <Row label="Memory" hint=mem_hint><Meter pct=mem /></Row>
                        {disk}
                        <Row label="Uptime" hint=up_hint><Value text=up /></Row>
                    }
                })}
            </RpcStatus>
            {(config::feature_untracked(usage::FEATURE) == Some(true)).then(|| view! {
                <Row label="What's using it" hint="Load per agent, advice, and limits for agents are in the host page's Performance section">
                    <Button label="Open Performance" on_press=Callback::new(|_| usage::open(crate::state::get())) />
                </Row>
            })}
        </Section>
        <Section title="Storage">
            <Row label="Clean up disk space" hint="Analyse, clean by category and the disk map live in the Storage tool">
                <Button
                    label="Open Storage"
                    disabled=!crate::state::disk::available()
                    on_press=Callback::new(|_| crate::state::get().ui.set_tool(crate::state::ui::Tool::Storage))
                />
            </Row>
        </Section>
        <RunningProcesses />
        <StorageAlerts />
    }
    .into_any()
}

/// Live agent provider processes with per-row and bulk idle unload (daemon-rs
/// `agentProcessLifecycle`).
#[component]
fn RunningProcesses() -> impl IntoView {
    use crate::state::processes::{self, Process};
    let app = crate::state::get();
    if config::feature_untracked(processes::FEATURE) != Some(true) {
        return ().into_any();
    }
    let rev = processes::rev();
    let rpc = config::use_rpc(
        |c: DaemonClient| async move { processes::list(&c).await },
        Signal::derive(move || {
            rev.track();
            true
        }),
        Some(10_000),
    );
    // Reload when an unload finishes anywhere (toast or this page).
    Effect::new(move |prev: Option<u64>| {
        let r = rev.get();
        if prev.is_some_and(|p| p != r) {
            rpc.reload();
        }
        r
    });
    let busy = RwSignal::new(None::<String>);
    let list = Memo::new(move |_| rpc.data.get().map(|d| processes::parse_list(&d)));
    let hint = move || match list.get() {
        Some(Ok(l)) => {
            let idle = if l.idle_unload_minutes > 0.0 {
                format!("Idle agents unload after {} min", l.idle_unload_minutes)
            } else {
                "Idle unload off".into()
            };
            let warn = if l.threshold > 0.0 {
                format!(" · warns at {}", l.threshold)
            } else {
                String::new()
            };
            format!(
                "{} live · {idle}{warn}. Unloaded agents resume on their next prompt.",
                l.live_count
            )
        }
        _ => "Provider sessions the host keeps open".into(),
    };
    let unload = move |id: Option<String>| {
        busy.set(Some(id.clone().unwrap_or_else(|| "*".into())));
        processes::unload(app, id.map(|i| vec![i]), move || {
            busy.try_set(None);
        });
    };
    let row = move |p: Process| {
        let id = p.agent_id.clone();
        let title = p
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "Untitled session".into());
        let mut sub = vec![p.provider.clone()];
        match &p.idle_since {
            Some(t) if p.status != "running" => sub.push(format!("idle since {}", config::ago(t))),
            _ => sub.push(p.status.clone()),
        }
        if let Some(m) = p.memory_bytes {
            sub.push(fmt_bytes(m));
        }
        if let Some(pid) = p.pid {
            sub.push(format!("pid {pid}"));
        }
        let unloadable = p.unloadable;
        let mine = id.clone();
        view! {
            <Item title=title sub=sub.join(" · ")>
                {unloadable.then(|| view! {
                    <Button
                        label="Unload"
                        busy=Signal::derive(move || busy.get().as_deref() == Some(mine.as_str()))
                        disabled=Signal::derive(move || busy.get().is_some())
                        on_press=Callback::new(move |_| unload(Some(id.clone())))
                    />
                })}
            </Item>
        }
    };
    view! {
        <Section title="Running processes">
            <Row label="Agent processes" hint=Signal::derive(hint)>
                <Button
                    label="Unload all idle"
                    busy=Signal::derive(move || busy.get().as_deref() == Some("*"))
                    disabled=Signal::derive(move || busy.get().is_some() || !matches!(list.get(), Some(Ok(l)) if l.processes.iter().any(|p| p.unloadable)))
                    on_press=Callback::new(move |_| unload(None))
                />
            </Row>
            <RpcStatus rpc=rpc what="agent processes">
                {move || match list.get() {
                    Some(Ok(l)) if l.processes.is_empty() => view! { <Note>"No agent processes are live."</Note> }.into_any(),
                    Some(Ok(l)) => l.processes.into_iter().map(row).collect_view().into_any(),
                    Some(Err(e)) => view! { <ErrorLine text=Some(e) /> }.into_any(),
                    None => ().into_any(),
                }}
            </RpcStatus>
        </Section>
    }
    .into_any()
}

fn set_alerts(patch: Value) {
    config::get().patch(json!({ "storage": { "alerts": patch } }));
}

fn to_bytes(gib: Option<f64>) -> f64 {
    gib.unwrap_or(1.0).max(1.0) * GIB
}

#[component]
fn StorageAlerts() -> impl IntoView {
    let cfg = config::get();
    let supported = config::feature_untracked("storageAlerts") == Some(true);
    let alerts = Memo::new(move |_| cfg.at("/storage/alerts").filter(Value::is_object));
    move || {
        let a = alerts.get().filter(|_| supported)?;
        let gib = |k: &str| Some((num(&a, k) / GIB).round());
        let (warn, crit) = (gib("/warnBytes"), gib("/criticalBytes"));
        let enabled = a.get("enabled") == Some(&Value::Bool(true));
        let critical_only = s(&a, "notifyAt") == "critical";
        Some(view! {
            <Section title="Storage alerts">
                <Row label="Alerts" hint="Notify when Frogg-owned storage grows past a threshold">
                    <Toggle
                        value=enabled
                        on_change=Callback::new(|v: bool| set_alerts(json!({ "enabled": v })))
                        label="Alerts"
                    />
                </Row>
                <Row label="Warning at">
                    <NumField
                        value=warn
                        on_change=Callback::new(|v| set_alerts(json!({ "warnBytes": to_bytes(v) })))
                        unit="GiB"
                        min=1.0
                    />
                </Row>
                <Row label="Critical at">
                    <NumField
                        value=crit
                        on_change=Callback::new(|v| set_alerts(json!({ "criticalBytes": to_bytes(v) })))
                        unit="GiB"
                        min=1.0
                    />
                </Row>
                <Row label="Notify only at critical">
                    <Toggle
                        value=critical_only
                        on_change=Callback::new(|v: bool| set_alerts(json!({ "notifyAt": if v { "critical" } else { "warn" } })))
                        label="Notify only at critical"
                    />
                </Row>
            </Section>
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentages() {
        assert_eq!(pct(1.0, 4.0), Some(25.0));
        assert_eq!(pct(1.0, 0.0), None);
    }
}
