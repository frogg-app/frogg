//! `diagnostics.request` (Node `session/daemon/diagnostics.ts`
//! `collectDaemonDiagnostics`): a redacted plain-text report of the daemon
//! process, host, agents, workspaces, providers, tools and the daemon log tail.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Value};

use super::Hub;

const BRAND: &str = "Frogg";
const TOOL_OUTPUT_LIMIT: usize = 512;
const LOG_TAIL_LINES: usize = 80;
const LOG_TAIL_MAX_BYTES: u64 = 64 * 1024;

type Entries = Vec<(String, String)>;

fn e(label: &str, value: impl Into<String>) -> (String, String) {
    (label.to_string(), value.into())
}

impl Hub {
    /// `handleDiagnosticsRequest`: always answers, with any failure in the text.
    pub(super) async fn daemon_diagnostics(&self, message: &Value) -> Value {
        let request_id = message.get("requestId").cloned().unwrap_or(json!(""));
        let diagnostic = self.collect_diagnostics().await;
        json!({ "type": "diagnostics.response",
                "payload": { "requestId": request_id, "diagnostic": diagnostic } })
    }

    async fn collect_diagnostics(&self) -> String {
        let home = self.home.clone();
        let server_id = std::fs::read_to_string(home.join("server-id"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".into());
        let mut sections = vec![format_section(
            &format!("{BRAND} diagnostics"),
            &[
                e("Collected at", crate::now_iso8601()),
                e("Server ID", server_id),
                e("Daemon version", env!("CARGO_PKG_VERSION")),
            ],
        )];
        sections.push(format_section("Daemon process", &process_entries(&home)));
        sections.push(format_section("System", &system_entries()));
        sections.push(format_section("Disk", &disk_entries(&home)));
        sections.push(format_section("Agents", &self.agent_entries()));
        sections.push(format_section("Memory", &self.memory_entries()));
        sections.push(format_section("Workspaces", &self.workspace_entries()));
        sections.push(format_section("Providers", &self.provider_entries()));
        sections.push(format_section("Tools", &tool_entries().await));
        sections.push(log_tail_section(&home.join("daemon.log")));
        redact_diagnostic(&sections.join("\n\n"))
    }

    fn agent_entries(&self) -> Entries {
        let state = self.state.lock().unwrap();
        let mut by_provider = BTreeMap::new();
        let mut by_lifecycle = BTreeMap::new();
        let mut pending = 0;
        for agent in state.agents.values() {
            let p = agent
                .str("provider")
                .filter(|s| !s.is_empty())
                .unwrap_or("unknown");
            *by_provider.entry(p.to_string()).or_insert(0usize) += 1;
            *by_lifecycle
                .entry(agent.status.to_string())
                .or_insert(0usize) += 1;
            pending += agent.permissions.len();
        }
        vec![
            e("Total", state.agents.len().to_string()),
            e("By provider", format_counts(&by_provider)),
            e("By lifecycle", format_counts(&by_lifecycle)),
            e("Pending permissions", pending.to_string()),
        ]
    }

    /// What the daemon holds in memory, structure by structure, so growth can be put
    /// down to something. Sizes are the rows' JSON length, a floor for what they cost.
    fn memory_entries(&self) -> Entries {
        struct Count(u64);
        impl std::io::Write for Count {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0 += buf.len() as u64;
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        fn size(timeline: &crate::store::timeline::Timeline) -> u64 {
            let mut count = Count(0);
            let _ = serde_json::to_writer(&mut count, &timeline.rows);
            count.0
        }
        // One agent at a time: measuring everything under the lock would stall every
        // agent for as long as it takes to walk hundreds of megabytes.
        let (agent_ids, subagent_ids): (Vec<String>, Vec<(String, String)>) = {
            let state = self.state.lock().unwrap();
            (
                state.agents.keys().cloned().collect(),
                state.subagents.keys().cloned().collect(),
            )
        };
        let (mut loaded, mut rows, mut bytes, mut largest) = (0usize, 0usize, 0u64, 0u64);
        for id in &agent_ids {
            let state = self.state.lock().unwrap();
            let Some(agent) = state.agents.get(id).filter(|a| !a.timeline.rows.is_empty()) else {
                continue;
            };
            let b = size(&agent.timeline);
            loaded += 1;
            rows += agent.timeline.rows.len();
            bytes += b;
            largest = largest.max(b);
        }
        let (mut sub_rows, mut sub_bytes) = (0usize, 0u64);
        for id in &subagent_ids {
            let state = self.state.lock().unwrap();
            if let Some(sub) = state.subagents.get(id) {
                sub_rows += sub.timeline.rows.len();
                sub_bytes += size(&sub.timeline);
            }
        }
        let mut out = Vec::new();
        if let Some(rss) = proc_status_kib("VmRSS") {
            out.push(e("Resident", format_bytes(rss * 1024)));
        }
        if let Some(peak) = proc_status_kib("VmHWM") {
            out.push(e("Resident peak", format_bytes(peak * 1024)));
        }
        out.push(e(
            "Agent timelines",
            format!(
                "{} in {rows} rows of {loaded} agents (largest {})",
                format_bytes(bytes),
                format_bytes(largest)
            ),
        ));
        out.push(e(
            "Subagent timelines",
            format!(
                "{} in {sub_rows} rows of {} subagents",
                format_bytes(sub_bytes),
                subagent_ids.len()
            ),
        ));
        out.push(e(
            "Archived transcript cache",
            format_bytes(crate::workspaces::archived_chats::cache_bytes() as u64),
        ));
        out
    }

    fn workspace_entries(&self) -> Entries {
        let registry = self.registry();
        let active_projects = registry
            .projects
            .iter()
            .filter(|p| p.archived_at.is_none())
            .count();
        let active: Vec<_> = registry
            .workspaces
            .iter()
            .filter(|w| w.archived_at.is_none())
            .collect();
        let mut by_kind = BTreeMap::new();
        for w in &active {
            let kind = serde_json::to_value(&w.kind)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "unknown".into());
            *by_kind.entry(kind).or_insert(0usize) += 1;
        }
        vec![
            e(
                "Projects",
                format!(
                    "{active_projects} active / {} total",
                    registry.projects.len()
                ),
            ),
            e(
                "Workspaces",
                format!(
                    "{} active / {} total",
                    active.len(),
                    registry.workspaces.len()
                ),
            ),
            e("Workspaces by kind", format_counts(&by_kind)),
        ]
    }

    fn provider_entries(&self) -> Entries {
        let providers = self.provider_availability();
        let available = providers.iter().filter(|p| p["available"] == true).count();
        let unavailable: Vec<String> = providers
            .iter()
            .filter(|p| p["available"] != true)
            .map(|p| {
                let id = p["provider"].as_str().unwrap_or("unknown");
                match p["error"].as_str() {
                    Some(err) => format!("{id} ({err})"),
                    None => id.to_string(),
                }
            })
            .collect();
        vec![
            e("Total", providers.len().to_string()),
            e("Available", available.to_string()),
            e(
                "Unavailable",
                if unavailable.is_empty() {
                    "none".into()
                } else {
                    unavailable.join(", ")
                },
            ),
        ]
    }
}

fn format_section(title: &str, entries: &[(String, String)]) -> String {
    std::iter::once(title.to_string())
        .chain(entries.iter().map(|(l, v)| format!("  {l}: {v}")))
        .collect::<Vec<_>>()
        .join("\n")
}

fn format_counts(counts: &BTreeMap<String, usize>) -> String {
    if counts.is_empty() {
        return "none".into();
    }
    counts
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn env_value(names: &[&str]) -> Option<String> {
    for name in names {
        if let Ok(v) = std::env::var(name) {
            if !v.is_empty() {
                return Some(v);
            }
        }
    }
    std::env::vars().find_map(|(k, v)| {
        (!v.is_empty() && names.iter().any(|n| n.eq_ignore_ascii_case(&k))).then_some(v)
    })
}

fn process_entries(home: &Path) -> Entries {
    let shell = env_value(&["SHELL"])
        .map(|s| format!("SHELL={s}"))
        .or_else(|| env_value(&["ComSpec", "COMSPEC"]).map(|s| format!("ComSpec={s}")))
        .unwrap_or_else(|| "unset".into());
    let mut out = vec![
        e("PID", std::process::id().to_string()),
        e("Runtime", format!("{BRAND} daemon (Rust)")),
        e(
            "Executable",
            std::env::current_exe().map_or("unknown".into(), |p| p.display().to_string()),
        ),
        e(
            "PATH",
            env_value(&["PATH", "Path"]).unwrap_or_else(|| "unset".into()),
        ),
        e("Shell", shell),
    ];
    if let Some(secs) = process_uptime_secs() {
        out.push(e("Uptime", format_duration_secs(secs)));
    }
    out.push(e(&format!("{BRAND} home"), home.display().to_string()));
    if let Some(rss) = proc_status_kib("VmRSS") {
        out.push(e("RSS", format_bytes(rss * 1024)));
    }
    out
}

#[cfg(target_os = "linux")]
fn proc_status_kib(key: &str) -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status.lines().find_map(|l| {
        let rest = l.strip_prefix(key)?.strip_prefix(':')?;
        rest.split_whitespace().next()?.parse().ok()
    })
}
#[cfg(not(target_os = "linux"))]
fn proc_status_kib(_key: &str) -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
fn process_uptime_secs() -> Option<u64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // Fields after the `(comm)`; starttime is field 22 overall, 20th after comm.
    let after = &stat[stat.rfind(')')? + 2..];
    let start_ticks: u64 = after.split_whitespace().nth(19)?.parse().ok()?;
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if ticks <= 0 {
        return None;
    }
    let uptime: f64 = std::fs::read_to_string("/proc/uptime")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    Some(
        (uptime - start_ticks as f64 / ticks as f64)
            .max(0.0)
            .round() as u64,
    )
}
#[cfg(not(target_os = "linux"))]
fn process_uptime_secs() -> Option<u64> {
    None
}

fn system_entries() -> Entries {
    let mut out = vec![
        e(
            "Platform",
            format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        ),
        e(
            "CPU cores",
            std::thread::available_parallelism().map_or("unknown".into(), |n| n.to_string()),
        ),
    ];
    #[cfg(target_os = "linux")]
    {
        if let Ok(release) = std::fs::read_to_string("/proc/sys/kernel/osrelease") {
            out.insert(0, e("OS", format!("Linux {}", release.trim())));
        }
        if let Ok(load) = std::fs::read_to_string("/proc/loadavg") {
            let loads: Vec<&str> = load.split_whitespace().take(3).collect();
            out.push(e("Load avg", loads.join(", ")));
        }
        let mem = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let field = |key: &str| {
            mem.lines().find_map(|l| {
                l.strip_prefix(key)?
                    .strip_prefix(':')?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
        };
        if let (Some(free), Some(total)) = (field("MemAvailable"), field("MemTotal")) {
            out.push(e(
                "Memory free",
                format!(
                    "{} / {}",
                    format_bytes(free * 1024),
                    format_bytes(total * 1024)
                ),
            ));
        }
    }
    out
}

#[cfg(unix)]
fn disk_entries(home: &Path) -> Entries {
    use std::os::unix::ffi::OsStrExt;
    let mut out = vec![e("Path", home.display().to_string())];
    let Ok(c) = std::ffi::CString::new(home.as_os_str().as_bytes()) else {
        return out;
    };
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } == 0 {
        let frsize = st.f_frsize as u64;
        out.push(e(
            "Free",
            format!(
                "{} / {}",
                format_bytes(st.f_bavail as u64 * frsize),
                format_bytes(st.f_blocks as u64 * frsize)
            ),
        ));
    } else {
        out.push(e("Error", std::io::Error::last_os_error().to_string()));
    }
    out
}
#[cfg(not(unix))]
fn disk_entries(home: &Path) -> Entries {
    vec![e("Path", home.display().to_string())]
}

async fn check_tool(command: &str, args: &[&str]) -> String {
    let run = crate::command::tool(command)
        .args(args)
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(std::time::Duration::from_secs(3), run).await {
        Ok(Ok(o)) => {
            let out = String::from_utf8_lossy(if o.stdout.is_empty() {
                &o.stderr
            } else {
                &o.stdout
            })
            .trim()
            .to_string();
            if out.is_empty() {
                "ok".into()
            } else {
                truncate(&out, TOOL_OUTPUT_LIMIT)
            }
        }
        Ok(Err(err)) => format!("error: {}", truncate(&err.to_string(), TOOL_OUTPUT_LIMIT)),
        Err(_) => "error: timed out".into(),
    }
}

async fn tool_entries() -> Entries {
    let (git, gh) = tokio::join!(
        check_tool("git", &["-c", "core.fsmonitor=false", "--version"]),
        check_tool("gh", &["--version"]),
    );
    vec![e("git", git), e("gh", gh)]
}

fn truncate(value: &str, max: usize) -> String {
    let t = value.trim();
    if t.chars().count() <= max {
        return t.to_string();
    }
    format!("{}...(truncated)", t.chars().take(max).collect::<String>())
}

fn log_tail_section(path: &Path) -> String {
    let head = format!("Daemon log tail\n  Path: {}", path.display());
    match tail_file(path) {
        Ok(tail) if tail.is_empty() => format!("{head}\n  No log lines found"),
        Ok(tail) => format!("{head}\n{tail}"),
        Err(err) => format!("{head}\n  Error: {err}"),
    }
}

fn tail_file(path: &Path) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let size = f.metadata()?.len();
    let len = size.min(LOG_TAIL_MAX_BYTES);
    f.seek(SeekFrom::Start(size - len))?;
    let mut buf = Vec::with_capacity(len as usize);
    f.take(len).read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.split('\n').filter(|l| !l.is_empty()).collect();
    let start = lines.len().saturating_sub(LOG_TAIL_LINES);
    Ok(lines[start..]
        .iter()
        .map(|l| format!("  {l}"))
        .collect::<Vec<_>>()
        .join("\n"))
}

fn format_duration_secs(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, (seconds % 3600) / 60, seconds % 60);
    if h > 0 {
        format!("{h}h {m}m {s}s")
    } else if m > 0 {
        format!("{m}m {s}s")
    } else {
        format!("{s}s")
    }
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut i = 0;
    while value >= 1024.0 && i < UNITS.len() - 1 {
        value /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{value:.0} {}", UNITS[i])
    } else {
        format!("{value:.1} {}", UNITS[i])
    }
}

/// `redactDiagnostic`: pairing links, query-string secrets and `key: value` secrets.
pub(crate) fn redact_diagnostic(value: &str) -> String {
    use regex::Regex;
    use std::sync::LazyLock;
    static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)frogg://\S+").unwrap());
    static QUERY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)([?&](?:password|token|secret|key|publicKey|daemonPublicKeyB64)=)[^&\s"']+"#,
        )
        .unwrap()
    });
    static PAIR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)((?:password|token|secret|authorization|api[_-]?key|daemonPublicKeyB64|relayKey)\s*[:=]\s*)("[^"]+"|'[^']+'|[^\s,}]+)"#,
        )
        .unwrap()
    });
    let out = LINK.replace_all(value, "frogg://[redacted]");
    let out = QUERY.replace_all(&out, "${1}[redacted]");
    PAIR.replace_all(&out, "${1}[redacted]").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_secrets_like_node() {
        let r = redact_diagnostic(
            "open frogg://pair?x=1 then ?token=abc&a=b and password: hunter2, api_key=\"q w\"",
        );
        assert!(!r.contains("pair?x"), "{r}");
        assert!(r.contains("frogg://[redacted]"));
        assert!(!r.contains("hunter2"), "{r}");
        assert!(!r.contains("q w"), "{r}");
    }

    #[test]
    fn formats_bytes_and_durations() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_duration_secs(3725), "1h 2m 5s");
        assert_eq!(format_duration_secs(65), "1m 5s");
    }
}
