//! Host › Resources & storage (ui-next `ResourcesStorage.tsx`): live CPU, memory, disk and
//! uptime, and storage alerts. Owned storage and per-category clean live in the Storage tool's
//! Clean up tab (`views/panels/storage_clean.rs`); this page links there.

use frogg_client_core::DaemonClient;
use leptos::prelude::*;
use serde_json::{json, Value};

use crate::components::Button;
use crate::state::config::{self, fmt_bytes, fmt_uptime, ns, s};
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
        return view! { <span class="set-muted">"This daemon is too old to report resources. Update it first."</span> }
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
        <StorageAlerts />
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
