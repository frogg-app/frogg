//! Failed-authentication throttle keyed by client address, ported from
//! `server/auth-rate-limit.ts`. After `max_failures` failures inside `window`
//! the key is blocked for `block`; while blocked, callers reject without checking
//! the secret at all. A success clears the key's failures.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const DEFAULT_MAX_FAILURES: usize = 10;
pub const DEFAULT_WINDOW: Duration = Duration::from_secs(5 * 60);
pub const DEFAULT_BLOCK: Duration = Duration::from_secs(5 * 60);
pub const DEFAULT_MAX_KEYS: usize = 4096;

struct Entry {
    failures: Vec<Instant>,
    blocked_until: Option<Instant>,
    last_seen: Instant,
}

impl Entry {
    fn blocked_at(&self, now: Instant) -> bool {
        self.blocked_until.is_some_and(|until| until > now)
    }
}

pub struct AuthFailureLimiter {
    max_failures: usize,
    window: Duration,
    block: Duration,
    max_keys: usize,
    entries: Mutex<HashMap<String, Entry>>,
}

impl Default for AuthFailureLimiter {
    fn default() -> Self {
        Self::new(
            DEFAULT_MAX_FAILURES,
            DEFAULT_WINDOW,
            DEFAULT_BLOCK,
            DEFAULT_MAX_KEYS,
        )
    }
}

impl AuthFailureLimiter {
    pub fn new(max_failures: usize, window: Duration, block: Duration, max_keys: usize) -> Self {
        Self {
            max_failures,
            window,
            block,
            max_keys,
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn is_blocked(&self, key: &str) -> bool {
        self.is_blocked_at(key, Instant::now())
    }

    pub fn record_failure(&self, key: &str) {
        self.record_failure_at(key, Instant::now())
    }

    pub fn record_success(&self, key: &str) {
        self.record_success_at(key, Instant::now())
    }

    /// Seconds until the key is unblocked, or 0.
    pub fn retry_after_seconds(&self, key: &str) -> u64 {
        let now = Instant::now();
        let entries = self.entries.lock().unwrap();
        match entries.get(key).and_then(|e| e.blocked_until) {
            Some(until) if until > now => (until - now).as_millis().div_ceil(1000) as u64,
            _ => 0,
        }
    }

    fn is_blocked_at(&self, key: &str, now: Instant) -> bool {
        self.entries
            .lock()
            .unwrap()
            .get(key)
            .is_some_and(|e| e.blocked_at(now))
    }

    fn record_failure_at(&self, key: &str, now: Instant) {
        let mut entries = self.entries.lock().unwrap();
        if !entries.contains_key(key) {
            entries.insert(
                key.to_string(),
                Entry {
                    failures: Vec::new(),
                    blocked_until: None,
                    last_seen: now,
                },
            );
            self.evict_if_full(&mut entries, now, key);
        }
        let entry = entries.get_mut(key).expect("inserted above");
        entry.last_seen = now;
        let window = self.window;
        entry
            .failures
            .retain(|at| now.saturating_duration_since(*at) < window);
        entry.failures.push(now);
        if entry.failures.len() >= self.max_failures {
            entry.blocked_until = Some(now + self.block);
            entry.failures.clear();
        }
    }

    fn record_success_at(&self, key: &str, now: Instant) {
        let mut entries = self.entries.lock().unwrap();
        if entries.get(key).is_some_and(|e| !e.blocked_at(now)) {
            entries.remove(key);
        }
    }

    /// Frees room for `keep`, the key just inserted, which is never the victim:
    /// expired keys first, then the stalest unblocked key, and only then a blocked one.
    fn evict_if_full(&self, entries: &mut HashMap<String, Entry>, now: Instant, keep: &str) {
        if entries.len() <= self.max_keys {
            return;
        }
        let window = self.window;
        entries.retain(|k, e| {
            k == keep
                || e.blocked_at(now)
                || e.failures
                    .iter()
                    .any(|at| now.saturating_duration_since(*at) < window)
        });
        for blocked_too in [false, true] {
            while entries.len() > self.max_keys {
                let stalest = entries
                    .iter()
                    .filter(|(k, e)| k.as_str() != keep && (blocked_too || !e.blocked_at(now)))
                    .min_by_key(|(_, e)| e.last_seen)
                    .map(|(k, _)| k.clone());
                match stalest {
                    Some(k) => {
                        entries.remove(&k);
                    }
                    None => break,
                }
            }
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limiter(max_keys: usize) -> AuthFailureLimiter {
        AuthFailureLimiter::new(
            3,
            Duration::from_secs(60),
            Duration::from_secs(120),
            max_keys,
        )
    }

    #[test]
    fn blocks_after_max_failures_inside_the_window() {
        let l = limiter(16);
        let t = Instant::now();
        l.record_failure_at("a", t);
        l.record_failure_at("a", t + Duration::from_secs(1));
        assert!(!l.is_blocked_at("a", t + Duration::from_secs(2)));
        l.record_failure_at("a", t + Duration::from_secs(2));
        assert!(l.is_blocked_at("a", t + Duration::from_secs(3)));
        assert!(!l.is_blocked_at("b", t + Duration::from_secs(3)));
        assert!(!l.is_blocked_at("a", t + Duration::from_secs(123)));
    }

    #[test]
    fn failures_outside_the_window_do_not_count() {
        let l = limiter(16);
        let t = Instant::now();
        l.record_failure_at("a", t);
        l.record_failure_at("a", t + Duration::from_secs(1));
        l.record_failure_at("a", t + Duration::from_secs(70));
        assert!(!l.is_blocked_at("a", t + Duration::from_secs(70)));
    }

    #[test]
    fn success_clears_failures_but_not_an_active_block() {
        let l = limiter(16);
        let t = Instant::now();
        l.record_failure_at("a", t);
        l.record_failure_at("a", t);
        l.record_success_at("a", t);
        l.record_failure_at("a", t);
        assert!(!l.is_blocked_at("a", t));
        for _ in 0..3 {
            l.record_failure_at("b", t);
        }
        l.record_success_at("b", t);
        assert!(l.is_blocked_at("b", t));
    }

    #[test]
    fn memory_is_bounded_and_blocks_survive_eviction_first() {
        let l = limiter(2);
        let t = Instant::now();
        for _ in 0..3 {
            l.record_failure_at("blocked", t);
        }
        l.record_failure_at("x", t + Duration::from_secs(1));
        l.record_failure_at("y", t + Duration::from_secs(2));
        assert_eq!(l.len(), 2);
        assert!(l.is_blocked_at("blocked", t + Duration::from_secs(3)));
    }
}
