//! Port of `script-health-monitor.ts`: per-route health from TCP connect probes,
//! with a grace period after registration and a failure threshold before a
//! service is reported unhealthy.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Pending,
    Healthy,
    Unhealthy,
}

impl Health {
    /// The wire value: `pending` is reported as null.
    pub fn wire(self) -> Option<&'static str> {
        match self {
            Health::Pending => None,
            Health::Healthy => Some("healthy"),
            Health::Unhealthy => Some("unhealthy"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Target {
    pub hostname: String,
    pub workspace_id: String,
    pub port: u16,
}

struct RouteState {
    workspace_id: String,
    health: Health,
    failures: u32,
    registered_at: Instant,
}

pub struct HealthTracker {
    grace: Duration,
    failures_before_unhealthy: u32,
    routes: HashMap<String, RouteState>,
}

impl Default for HealthTracker {
    fn default() -> Self {
        Self {
            grace: Duration::from_secs(5),
            failures_before_unhealthy: 2,
            routes: HashMap::new(),
        }
    }
}

impl HealthTracker {
    #[allow(dead_code)]
    pub fn with(grace: Duration, failures_before_unhealthy: u32) -> Self {
        Self {
            grace,
            failures_before_unhealthy,
            routes: HashMap::new(),
        }
    }

    fn state(&mut self, target: &Target, now: Instant) -> &mut RouteState {
        self.routes
            .entry(target.hostname.clone())
            .or_insert_with(|| RouteState {
                workspace_id: target.workspace_id.clone(),
                health: Health::Pending,
                failures: 0,
                registered_at: now,
            })
    }

    pub fn health(&self, hostname: &str) -> Option<Health> {
        self.routes.get(hostname).map(|s| s.health)
    }

    /// Targets past their grace period, which the caller probes.
    pub fn due(&mut self, targets: &[Target], now: Instant) -> Vec<Target> {
        let grace = self.grace;
        targets
            .iter()
            .filter(|t| now.duration_since(self.state(t, now).registered_at) >= grace)
            .cloned()
            .collect()
    }

    /// Applies probe results; prunes routes no longer registered. Returns the
    /// workspaces whose health changed.
    pub fn apply(&mut self, targets: &[Target], results: &[(String, bool)]) -> HashSet<String> {
        let mut changed = HashSet::new();
        for (hostname, healthy) in results {
            let Some(state) = self.routes.get_mut(hostname) else {
                continue;
            };
            let before = state.health;
            if *healthy {
                state.failures = 0;
                state.health = Health::Healthy;
            } else {
                state.failures += 1;
                if state.failures >= self.failures_before_unhealthy {
                    state.health = Health::Unhealthy;
                }
            }
            if state.health != before {
                changed.insert(state.workspace_id.clone());
            }
        }
        let active: HashSet<&str> = targets.iter().map(|t| t.hostname.as_str()).collect();
        self.routes.retain(|h, _| active.contains(h.as_str()));
        changed
    }
}

/// A TCP connect to the service's loopback port.
pub async fn probe(port: u16, timeout: Duration) -> bool {
    matches!(
        tokio::time::timeout(timeout, tokio::net::TcpStream::connect(("127.0.0.1", port))).await,
        Ok(Ok(_))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tracks_grace_failures_and_recovery() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let target = Target {
            hostname: "web--p.localhost".into(),
            workspace_id: "ws".into(),
            port,
        };
        let targets = vec![target.clone()];
        let mut tracker = HealthTracker::with(Duration::from_millis(0), 2);
        let now = Instant::now();

        let due = tracker.due(&targets, now);
        assert_eq!(due.len(), 1);
        assert_eq!(tracker.health("web--p.localhost"), Some(Health::Pending));
        let up = probe(port, Duration::from_millis(500)).await;
        assert!(up);
        assert!(tracker
            .apply(&targets, &[(target.hostname.clone(), up)])
            .contains("ws"));
        assert_eq!(tracker.health(&target.hostname), Some(Health::Healthy));

        drop(listener);
        // Probe a port nothing listens on (the dropped one may be re-bound by parallel tests).
        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let down = probe(closed, Duration::from_millis(500)).await;
        assert!(!down);
        // One failure is tolerated, the second flips it.
        assert!(tracker
            .apply(&targets, &[(target.hostname.clone(), down)])
            .is_empty());
        assert!(tracker
            .apply(&targets, &[(target.hostname.clone(), down)])
            .contains("ws"));
        assert_eq!(
            tracker.health(&target.hostname).unwrap().wire(),
            Some("unhealthy")
        );

        // A route that disappears is pruned.
        tracker.apply(&[], &[]);
        assert_eq!(tracker.health(&target.hostname), None);
    }

    #[test]
    fn grace_period_defers_probing() {
        let t = Target {
            hostname: "h".into(),
            workspace_id: "w".into(),
            port: 1,
        };
        let mut tracker = HealthTracker::default();
        assert!(tracker.due(&[t], Instant::now()).is_empty());
    }
}
