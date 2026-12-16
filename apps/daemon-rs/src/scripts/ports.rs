//! Port of `workspace-service-port-allocator.ts` and
//! `workspace-service-port-registry.ts`: pick a port for a workspace service
//! (port script, configured range, or any free port) and keep each workspace's
//! port plan so peers see stable, unique ports.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;
use tokio::sync::Mutex;

const PORT_SCRIPT_TIMEOUT: Duration = Duration::from_secs(10);
const PORT_SCRIPT_MAX_OUTPUT_BYTES: usize = 1024;
const MAX_DYNAMIC_PORT_ALLOCATION_ATTEMPTS: usize = 10;

/// `worktree.servicePorts` / the global `servicePorts` from frogg.json or config.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PortAllocation {
    pub port_script: Option<String>,
    pub range: Option<String>,
}

pub struct AllocateRequest<'a> {
    pub allocation: Option<&'a PortAllocation>,
    pub cwd: &'a Path,
    pub script_name: &'a str,
    pub workspace_id: &'a str,
    pub branch_name: Option<&'a str>,
    pub reserved: &'a HashSet<u16>,
}

/// `allocateWorkspaceServicePort`.
pub async fn allocate(request: &AllocateRequest<'_>) -> anyhow::Result<u16> {
    let allocation = request.allocation;
    if let Some(script) = allocation.and_then(|a| a.port_script.as_deref()) {
        return allocate_from_script(script, request).await;
    }
    if let Some(range) = allocation.and_then(|a| a.range.as_deref()) {
        let (start, end) = parse_range(range)?;
        return allocate_from_range(start, end, request.reserved);
    }
    find_free_port()
}

/// `findFreePort`: let the OS pick an ephemeral loopback port.
pub fn find_free_port() -> anyhow::Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

fn is_port_available(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn parse_range(value: &str) -> anyhow::Result<(u16, u16)> {
    let parsed = value
        .split_once('-')
        .and_then(|(a, b)| Some((a.parse::<u16>().ok()?, b.parse::<u16>().ok()?)));
    match parsed {
        Some((start, end)) if start >= 1 && start <= end => Ok((start, end)),
        _ => anyhow::bail!("Invalid service port range '{value}'"),
    }
}

fn allocate_from_range(start: u16, end: u16, reserved: &HashSet<u16>) -> anyhow::Result<u16> {
    let count = u32::from(end - start) + 1;
    // Random start offset, like the TS allocator, so parallel workspaces spread out.
    let offset = (uuid::Uuid::new_v4().as_u128() % u128::from(count)) as u32;
    for step in 0..count {
        let port = (u32::from(start) + (offset + step) % count) as u16;
        if reserved.contains(&port) {
            continue;
        }
        if is_port_available(port) {
            return Ok(port);
        }
    }
    anyhow::bail!("No available service port in configured range {start}-{end}")
}

async fn allocate_from_script(command: &str, request: &AllocateRequest<'_>) -> anyhow::Result<u16> {
    let branch = request.branch_name.unwrap_or("");
    let cwd = request.cwd.to_string_lossy().into_owned();
    let mut child = tokio::process::Command::new(command);
    child
        .args([request.script_name, request.workspace_id, branch, &cwd])
        .current_dir(request.cwd)
        .env("FROGG_SCRIPTNAME", request.script_name)
        .env("FROGG_WORKSPACE_ID", request.workspace_id)
        .env("FROGG_BRANCH_NAME", branch)
        .env("FROGG_WORKTREE_PATH", &cwd)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let fail = |detail: String| anyhow::anyhow!("Service port script '{command}' failed: {detail}");
    let output = tokio::time::timeout(PORT_SCRIPT_TIMEOUT, child.output())
        .await
        .map_err(|_| fail("timed out".into()))?
        .map_err(|e| fail(e.to_string()))?;
    if !output.status.success() {
        return Err(fail(format!("exited with {}", output.status)));
    }
    if output.stdout.len() > PORT_SCRIPT_MAX_OUTPUT_BYTES {
        return Err(fail("stdout maxBuffer length exceeded".into()));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let text = text.trim();
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        anyhow::bail!("Service port script '{command}' must print exactly one TCP port");
    }
    let port = text
        .parse::<u16>()
        .ok()
        .filter(|p| *p >= 1)
        .ok_or_else(|| {
            anyhow::anyhow!("Service port script '{command}' returned invalid TCP port '{text}'")
        })?;
    if request.reserved.contains(&port) {
        anyhow::bail!("Service port script '{command}' returned reserved port {port}");
    }
    Ok(port)
}

/// A service as declared in frogg.json: a fixed `port`, or dynamic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceDecl {
    pub script_name: String,
    pub port: Option<u16>,
}

#[derive(Default)]
struct PlanState {
    plans: HashMap<String, HashMap<String, u16>>,
    /// Dynamic port -> owning (workspace, script), across all workspaces.
    dynamic_owners: HashMap<u16, (String, String)>,
}

/// The daemon-wide port plan registry. One lock serialises plan creation, which
/// replaces the TS pending-promise dedup: a second caller waits and reads the plan.
#[derive(Default)]
pub struct PortPlans {
    state: Mutex<PlanState>,
}

impl PortPlans {
    /// `ensureWorkspaceServicePortPlan`: the existing plan, or a new one with
    /// explicit ports first and dynamic ports unique across the daemon.
    pub async fn ensure<F, Fut>(
        &self,
        workspace_id: &str,
        services: &[ServiceDecl],
        allocate: F,
    ) -> anyhow::Result<HashMap<String, u16>>
    where
        F: Fn(String, HashSet<u16>) -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<u16>>,
    {
        let mut state = self.state.lock().await;
        if let Some(plan) = state.plans.get(workspace_id) {
            return Ok(plan.clone());
        }
        let mut explicit = HashSet::new();
        for service in services {
            if let Some(port) = service.port {
                if !explicit.insert(port) {
                    anyhow::bail!(
                        "Service '{}' has a duplicate port {port}",
                        service.script_name
                    );
                }
            }
        }
        let mut plan = HashMap::new();
        for service in services {
            let port = match service.port {
                Some(port) => port,
                None => {
                    let reserved: HashSet<u16> =
                        explicit.iter().chain(plan.values()).copied().collect();
                    match resolve_dynamic(&mut state, workspace_id, service, &reserved, &allocate)
                        .await
                    {
                        Ok(port) => port,
                        Err(err) => {
                            release_locked(&mut state, workspace_id);
                            return Err(err);
                        }
                    }
                }
            };
            plan.insert(service.script_name.clone(), port);
        }
        state.plans.insert(workspace_id.to_string(), plan.clone());
        Ok(plan)
    }

    /// `refreshWorkspaceServicePort`: re-pick one service's port (a stopped
    /// service restarting), releasing its old dynamic port when it changes.
    pub async fn refresh<F, Fut>(
        &self,
        workspace_id: &str,
        service: &ServiceDecl,
        allocate: F,
    ) -> anyhow::Result<u16>
    where
        F: Fn(String, HashSet<u16>) -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<u16>>,
    {
        let mut state = self.state.lock().await;
        let plan = state.plans.get(workspace_id).cloned().unwrap_or_default();
        let mut reserved: HashSet<u16> = plan.values().copied().collect();
        if let Some(previous) = plan.get(&service.script_name) {
            reserved.remove(previous);
        }
        let old_dynamic = dynamic_port_of(&state, workspace_id, &service.script_name);
        let port = match service.port {
            Some(port) if reserved.contains(&port) => anyhow::bail!(
                "Service '{}' has a duplicate port {port}",
                service.script_name
            ),
            Some(port) => port,
            None => {
                resolve_dynamic(&mut state, workspace_id, service, &reserved, &allocate).await?
            }
        };
        if let Some(old) = old_dynamic.filter(|old| *old != port) {
            state.dynamic_owners.remove(&old);
        }
        state
            .plans
            .entry(workspace_id.to_string())
            .or_default()
            .insert(service.script_name.clone(), port);
        Ok(port)
    }

    /// `releaseWorkspaceServicePortPlan`: on archive, free the plan and its dynamic ports.
    pub async fn release(&self, workspace_id: &str) {
        release_locked(&mut *self.state.lock().await, workspace_id);
    }

    #[allow(dead_code)]
    pub async fn plan(&self, workspace_id: &str) -> Option<HashMap<String, u16>> {
        self.state.lock().await.plans.get(workspace_id).cloned()
    }
}

fn dynamic_port_of(state: &PlanState, workspace_id: &str, script_name: &str) -> Option<u16> {
    state
        .dynamic_owners
        .iter()
        .find(|(_, (w, s))| w == workspace_id && s == script_name)
        .map(|(port, _)| *port)
}

fn release_locked(state: &mut PlanState, workspace_id: &str) {
    state.plans.remove(workspace_id);
    state.dynamic_owners.retain(|_, (w, _)| w != workspace_id);
}

async fn resolve_dynamic<F, Fut>(
    state: &mut PlanState,
    workspace_id: &str,
    service: &ServiceDecl,
    reserved: &HashSet<u16>,
    allocate: &F,
) -> anyhow::Result<u16>
where
    F: Fn(String, HashSet<u16>) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<u16>>,
{
    let owner = (workspace_id.to_string(), service.script_name.clone());
    for _ in 0..MAX_DYNAMIC_PORT_ALLOCATION_ATTEMPTS {
        let mut unavailable = reserved.clone();
        for (port, port_owner) in &state.dynamic_owners {
            if *port_owner != owner {
                unavailable.insert(*port);
            }
        }
        let port = allocate(service.script_name.clone(), unavailable).await?;
        if reserved.contains(&port) {
            continue;
        }
        if state
            .dynamic_owners
            .get(&port)
            .is_some_and(|existing| *existing != owner)
        {
            continue;
        }
        state.dynamic_owners.retain(|_, o| *o != owner);
        state.dynamic_owners.insert(port, owner);
        return Ok(port);
    }
    anyhow::bail!(
        "Could not allocate a unique port for service '{}' after {MAX_DYNAMIC_PORT_ALLOCATION_ATTEMPTS} attempts",
        service.script_name
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU16, Ordering};
    use std::sync::Arc;

    fn decl(name: &str, port: Option<u16>) -> ServiceDecl {
        ServiceDecl {
            script_name: name.into(),
            port,
        }
    }

    /// An allocator that hands out a fixed sequence, ignoring reservations, so
    /// the registry's own uniqueness checks are what is tested.
    fn sequence(
        ports: &[u16],
    ) -> impl Fn(String, HashSet<u16>) -> std::future::Ready<anyhow::Result<u16>> {
        let ports = Arc::new(ports.to_vec());
        let next = Arc::new(AtomicU16::new(0));
        move |_, _| {
            let i = next.fetch_add(1, Ordering::SeqCst) as usize;
            std::future::ready(Ok(ports[i.min(ports.len() - 1)]))
        }
    }

    #[tokio::test]
    async fn plans_are_unique_across_workspaces_and_reused() {
        let plans = PortPlans::default();
        let a = plans
            .ensure(
                "ws-a",
                &[decl("web", Some(3000)), decl("api", None)],
                sequence(&[3000, 5001]),
            )
            .await
            .unwrap();
        assert_eq!(a["web"], 3000);
        // 3000 is explicit, so the allocator's first answer is retried.
        assert_eq!(a["api"], 5001);

        // ws-b's allocator first offers ws-a's dynamic port; it must be skipped.
        let b = plans
            .ensure("ws-b", &[decl("api", None)], sequence(&[5001, 5002]))
            .await
            .unwrap();
        assert_eq!(b["api"], 5002);

        // Reuse: an existing plan is returned without allocating.
        let again = plans
            .ensure("ws-a", &[decl("api", None)], |_, _| async {
                anyhow::bail!("must not allocate")
            })
            .await
            .unwrap();
        assert_eq!(again, a);

        // Releasing ws-a frees 5001 for others.
        plans.release("ws-a").await;
        let c = plans
            .ensure("ws-c", &[decl("api", None)], sequence(&[5001]))
            .await
            .unwrap();
        assert_eq!(c["api"], 5001);
    }

    #[tokio::test]
    async fn duplicate_explicit_ports_fail() {
        let plans = PortPlans::default();
        let err = plans
            .ensure(
                "ws",
                &[decl("a", Some(1)), decl("b", Some(1))],
                sequence(&[2]),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("duplicate port 1"));
        assert!(plans.plan("ws").await.is_none());
    }

    #[tokio::test]
    async fn exhausting_attempts_fails_and_releases() {
        let plans = PortPlans::default();
        plans
            .ensure("x", &[decl("s", None)], sequence(&[7000]))
            .await
            .unwrap();
        let err = plans
            .ensure("y", &[decl("s", None)], sequence(&[7000]))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("after 10 attempts"));
    }

    #[tokio::test]
    async fn refresh_repicks_and_frees_the_old_port() {
        let plans = PortPlans::default();
        plans
            .ensure("ws", &[decl("api", None)], sequence(&[6001]))
            .await
            .unwrap();
        let port = plans
            .refresh("ws", &decl("api", None), sequence(&[6002]))
            .await
            .unwrap();
        assert_eq!(port, 6002);
        assert_eq!(plans.plan("ws").await.unwrap()["api"], 6002);
        // 6001 is free again for another workspace.
        let other = plans
            .ensure("ws2", &[decl("api", None)], sequence(&[6001]))
            .await
            .unwrap();
        assert_eq!(other["api"], 6001);
    }

    #[tokio::test]
    async fn allocator_uses_range_script_and_free_port() {
        let dir = std::env::temp_dir().join(format!("frogg-ports-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let reserved = HashSet::new();
        let req = |allocation| AllocateRequest {
            allocation,
            cwd: &dir,
            script_name: "web",
            workspace_id: "ws1",
            branch_name: Some("dev"),
            reserved: &reserved,
        };

        assert!(allocate(&req(None)).await.unwrap() > 0);

        let free = find_free_port().unwrap();
        let range = PortAllocation {
            port_script: None,
            range: Some(format!("{free}-{free}")),
        };
        assert_eq!(allocate(&req(Some(&range))).await.unwrap(), free);
        // A held port is skipped; a one-port range then has nothing left.
        let hold = std::net::TcpListener::bind(("127.0.0.1", free)).unwrap();
        assert!(allocate(&req(Some(&range))).await.is_err());
        drop(hold);
        let bad = PortAllocation {
            port_script: None,
            range: Some("9-1".into()),
        };
        assert!(allocate(&req(Some(&bad)))
            .await
            .unwrap_err()
            .to_string()
            .contains("Invalid"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let script = dir.join("port.sh");
            std::fs::write(
                &script,
                "#!/bin/sh\n[ \"$1\" = web ] && [ \"$FROGG_BRANCH_NAME\" = dev ] && echo 4321\n",
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            let by_script = PortAllocation {
                port_script: Some(script.to_string_lossy().into_owned()),
                range: None,
            };
            assert_eq!(allocate(&req(Some(&by_script))).await.unwrap(), 4321);

            std::fs::write(&script, "#!/bin/sh\necho nope\n").unwrap();
            let err = allocate(&req(Some(&by_script))).await.unwrap_err();
            assert!(err.to_string().contains("must print exactly one TCP port"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
