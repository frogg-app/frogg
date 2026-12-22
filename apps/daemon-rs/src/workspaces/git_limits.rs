//! How many git processes the daemon runs at once and starts per second
//! (`git-process-scheduler.ts`, `daemon.git` in the settings).

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::{broadcast, OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

const SECOND: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq)]
struct Policy {
    concurrency: usize,
    per_second: usize,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            concurrency: 8,
            per_second: 2048,
        }
    }
}

impl Policy {
    /// From the resolved daemon config.
    fn of(config: &Value) -> Self {
        let default = Self::default();
        let at = |key: &str, default: usize| {
            let set = config["git"][key].as_u64().filter(|n| *n > 0);
            set.map_or(default, |n| {
                (n as usize).min(Semaphore::MAX_PERMITS.min(1 << 20))
            })
        };
        Self {
            concurrency: at("maxProcessConcurrency", default.concurrency),
            per_second: at("maxProcessesPerSecond", default.per_second),
        }
    }
}

struct Limits {
    state: Mutex<State>,
}

struct State {
    policy: Policy,
    slots: Arc<Semaphore>,
    /// When the processes of the last second were or will be started, oldest first.
    starts: VecDeque<Instant>,
}

impl Limits {
    fn new(policy: Policy) -> Self {
        Self {
            state: Mutex::new(State {
                policy,
                slots: Arc::new(Semaphore::new(policy.concurrency)),
                starts: VecDeque::new(),
            }),
        }
    }

    /// Calls already running or waiting finish under the limit they came in with.
    fn set(&self, policy: Policy) {
        let mut state = self.state.lock().unwrap();
        if state.policy.concurrency != policy.concurrency {
            state.slots = Arc::new(Semaphore::new(policy.concurrency));
        }
        state.policy = policy;
    }

    /// The permit is for one git process: hold it until that has ended, and start no other
    /// git call meanwhile, which could wait for this very permit.
    async fn slot(&self) -> OwnedSemaphorePermit {
        let slots = self.state.lock().unwrap().slots.clone();
        let permit = slots.acquire_owned().await.expect("never closed");
        let start = self.state.lock().unwrap().next_start(Instant::now());
        tokio::time::sleep_until(start).await;
        permit
    }
}

impl State {
    /// When the next process may start, counted as started then.
    fn next_start(&mut self, now: Instant) -> Instant {
        while self.starts.front().is_some_and(|at| *at + SECOND <= now) {
            self.starts.pop_front();
        }
        let over = self.starts.len().checked_sub(self.policy.per_second);
        let start = over.map_or(now, |i| self.starts[i] + SECOND).max(now);
        self.starts.push_back(start);
        start
    }
}

fn limits() -> &'static Limits {
    static LIMITS: OnceLock<Limits> = OnceLock::new();
    LIMITS.get_or_init(|| Limits::new(Policy::default()))
}

pub async fn slot() -> OwnedSemaphorePermit {
    limits().slot().await
}

/// Applies the settings of `home`, now and on every change.
pub fn follow_config(home: &Path) {
    let home = home.to_path_buf();
    let mut changes = crate::daemon_config_store::changes().subscribe();
    limits().set(Policy::of(&crate::daemon_config_store::get(&home)));
    tokio::spawn(async move {
        loop {
            let config = match changes.recv().await {
                Ok(config) => config,
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    crate::daemon_config_store::get(&home)
                }
                Err(broadcast::error::RecvError::Closed) => return,
            };
            limits().set(Policy::of(&config));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn policy(concurrency: usize, per_second: usize) -> Policy {
        Policy {
            concurrency,
            per_second,
        }
    }

    #[test]
    fn settings_become_a_policy() {
        let of = |git: Value| Policy::of(&json!({ "git": git }));
        assert!(of(json!({})) == policy(8, 2048));
        assert!(
            of(json!({ "maxProcessConcurrency": 2, "maxProcessesPerSecond": 5 })) == policy(2, 5)
        );
        assert!(of(json!({ "maxProcessConcurrency": 0 })) == policy(8, 2048));
    }

    #[tokio::test]
    async fn at_most_the_set_number_run_at_once() {
        let limits = Limits::new(policy(2, 1000));
        let held = [limits.slot().await, limits.slot().await];
        let wait = Duration::from_millis(100);
        assert!(tokio::time::timeout(wait, limits.slot()).await.is_err());
        // A raised limit counts at once; a freed slot too.
        limits.set(policy(3, 1000));
        let more = tokio::time::timeout(wait, limits.slot()).await.unwrap();
        limits.set(policy(1, 1000));
        let one = tokio::time::timeout(wait, limits.slot()).await.unwrap();
        assert!(tokio::time::timeout(wait, limits.slot()).await.is_err());
        drop(one);
        assert!(tokio::time::timeout(wait, limits.slot()).await.is_ok());
        drop((held, more));
    }

    #[tokio::test]
    async fn starts_are_spread_over_the_seconds() {
        let limits = Limits::new(policy(100, 3));
        let began = Instant::now();
        for _ in 0..7 {
            drop(limits.slot().await);
        }
        assert_eq!(began.elapsed().as_secs(), 2);
    }
}
