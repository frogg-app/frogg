//! `ProviderUsageService`: one cache entry per provider and config directory, a 30 s
//! floor on any caller's max age, in-flight dedupe and a 429 backoff that serves
//! the last good figures meanwhile.

use super::{unavailable, Env, FetchError, FetchResult, Fetcher, FETCHERS};
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

pub const DEFAULT_TTL_MS: i64 = 5 * 60 * 1000;
/// `MIN_PROVIDER_USAGE_MAX_AGE_MS`.
pub const MIN_MAX_AGE_MS: i64 = 30 * 1000;
const RATE_LIMIT_BASE_MS: i64 = 60 * 1000;
const RATE_LIMIT_MAX_MS: i64 = 15 * 60 * 1000;

pub type FetchFn =
    Arc<dyn Fn(&'static Fetcher, Option<PathBuf>) -> BoxFuture<'static, FetchResult> + Send + Sync>;

#[derive(Clone)]
struct Entry {
    fetched_at_ms: i64,
    usage: Value,
    last_good: Option<Value>,
    cooldown_until_ms: i64,
    consecutive_rate_limits: u32,
}

pub struct Service {
    fetch: FetchFn,
    ttl_ms: i64,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    entries: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Option<Entry>>>>>,
}

pub struct ListResult {
    pub fetched_at: String,
    pub providers: Vec<Value>,
}

impl Service {
    pub fn new(fetch: FetchFn, ttl_ms: i64, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Service {
            fetch,
            ttl_ms,
            now,
            entries: Mutex::default(),
        }
    }

    /// `listUsage`. `config_dirs` maps a provider id to the directory to read it from.
    pub async fn list(
        &self,
        max_age_ms: Option<i64>,
        config_dirs: &HashMap<String, PathBuf>,
    ) -> ListResult {
        let max_age = match max_age_ms {
            None => self.ttl_ms,
            Some(m) => self.ttl_ms.min(m.max(MIN_MAX_AGE_MS)),
        };
        let reads = FETCHERS
            .iter()
            .map(|f| self.read(f, config_dirs.get(f.id).cloned(), max_age));
        let entries = futures_util::future::join_all(reads).await;
        // The oldest figure in the answer is how fresh the answer is.
        let oldest = entries
            .iter()
            .map(|e| e.fetched_at_ms)
            .chain(std::iter::once((self.now)()))
            .min()
            .unwrap_or_default();
        ListResult {
            fetched_at: crate::push::time::format_iso_ms(oldest),
            providers: entries.into_iter().map(|e| e.usage).collect(),
        }
    }

    async fn read(&self, f: &'static Fetcher, dir: Option<PathBuf>, max_age: i64) -> Entry {
        let key = format!(
            "{}\0{}",
            f.id,
            dir.as_ref()
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or_default()
        );
        let slot = self.entries.lock().unwrap().entry(key).or_default().clone();
        // Holding the slot's lock while fetching is the in-flight dedupe: a second
        // reader waits, then finds the fresh entry.
        let mut slot = slot.lock().await;
        let now = (self.now)();
        if let Some(c) = slot.as_ref() {
            if now < c.cooldown_until_ms || now - c.fetched_at_ms < max_age {
                return c.clone();
            }
        }
        let result = (self.fetch)(f, dir).await;
        let entry = self.settle(f, result, slot.as_ref());
        *slot = Some(entry.clone());
        entry
    }

    fn settle(&self, f: &Fetcher, result: FetchResult, previous: Option<&Entry>) -> Entry {
        let now = (self.now)();
        let prev_good = previous.and_then(|p| p.last_good.clone());
        match result {
            Ok(usage) => Entry {
                fetched_at_ms: now,
                last_good: if usage["status"] == "error" {
                    prev_good
                } else {
                    Some(usage.clone())
                },
                usage,
                cooldown_until_ms: 0,
                consecutive_rate_limits: 0,
            },
            Err(FetchError::RateLimited(retry_after)) => {
                let n = previous.map_or(0, |p| p.consecutive_rate_limits) + 1;
                let backoff = (RATE_LIMIT_BASE_MS << (n - 1).min(10)).min(RATE_LIMIT_MAX_MS);
                let cooldown = backoff.max(retry_after.unwrap_or(0) as i64);
                tracing::warn!(
                    provider = f.id,
                    cooldown,
                    n,
                    "Provider usage API rate limited; holding off"
                );
                Entry {
                    // Keep the last good figures' age so the client sees how stale they are.
                    fetched_at_ms: match (&prev_good, previous) {
                        (Some(_), Some(p)) => p.fetched_at_ms,
                        _ => now,
                    },
                    usage: prev_good.clone().unwrap_or_else(|| {
                        unavailable(f, Some(FetchError::RateLimited(None).message()))
                    }),
                    last_good: prev_good,
                    cooldown_until_ms: now + cooldown,
                    consecutive_rate_limits: n,
                }
            }
            Err(FetchError::Failed(msg)) => {
                tracing::debug!(provider = f.id, error = %msg, "Provider usage fetch failed");
                Entry {
                    fetched_at_ms: now,
                    usage: unavailable(f, Some(msg)),
                    last_good: prev_good,
                    cooldown_until_ms: 0,
                    consecutive_rate_limits: 0,
                }
            }
        }
    }
}

/// The daemon's service for `user_home` (one per home, so tests with their own homes
/// never share a cache), fetching from the real provider APIs.
pub async fn list(
    user_home: PathBuf,
    max_age_ms: Option<i64>,
    config_dirs: &HashMap<String, PathBuf>,
) -> ListResult {
    static SERVICES: OnceLock<Mutex<HashMap<PathBuf, Arc<Service>>>> = OnceLock::new();
    let service = SERVICES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap()
        .entry(user_home.clone())
        .or_insert_with(|| {
            let fetch: FetchFn = Arc::new(move |f, dir| {
                let env = Env::host(user_home.clone());
                Box::pin(async move { super::fetch(f, &env, dir).await })
            });
            Arc::new(Service::new(
                fetch,
                DEFAULT_TTL_MS,
                Arc::new(crate::push::time::now_ms),
            ))
        })
        .clone();
    service.list(max_age_ms, config_dirs).await
}
