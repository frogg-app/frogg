//! How many worktree setups run at once, over the whole daemon. Setups mostly install
//! dependencies, and several `npm ci` together use more memory than many hosts have. The rest
//! wait in the order they came.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::sync::{oneshot, watch};

/// A setup that runs longer than this no longer holds others up. It is not stopped.
const HOLD: Duration = Duration::from_secs(10 * 60);
/// How soon a raised limit reaches those waiting.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

#[derive(Default)]
struct State {
    active: usize,
    waiting: VecDeque<oneshot::Sender<Slot>>,
}

pub struct Queue {
    state: Mutex<State>,
    hold: Duration,
    limit: Box<dyn Fn() -> usize + Send + Sync>,
}

/// The right to run. Given back when dropped, or after the queue's `hold`.
pub struct Slot(Arc<Held>);

struct Held {
    queue: Arc<Queue>,
    released: AtomicBool,
}

impl Held {
    fn release(&self) {
        if !self.released.swap(true, Ordering::SeqCst) {
            self.queue.lock().active -= 1;
            self.queue.admit();
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// The daemon's queue.
pub fn global() -> &'static Arc<Queue> {
    static QUEUE: OnceLock<Arc<Queue>> = OnceLock::new();
    QUEUE.get_or_init(|| Queue::new(HOLD, crate::resources::max_setups))
}

impl Queue {
    pub fn new(hold: Duration, limit: impl Fn() -> usize + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::default(),
            hold,
            limit: Box::new(limit),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Lets in as many as fit, first come first served.
    fn admit(self: &Arc<Self>) {
        let limit = (self.limit)().max(1);
        loop {
            let next = {
                let mut state = self.lock();
                if state.active >= limit {
                    return;
                }
                let Some(next) = state.waiting.pop_front() else {
                    return;
                };
                state.active += 1;
                next
            };
            // To one that gave up, the slot comes back by being dropped.
            let _ = next.send(Slot(Arc::new(Held {
                queue: self.clone(),
                released: AtomicBool::new(false),
            })));
        }
    }

    /// Waits for a slot; None once `cancel` says so. `on_wait` is called if there is none yet.
    pub async fn acquire(
        self: &Arc<Self>,
        cancel: &mut watch::Receiver<bool>,
        on_wait: impl FnOnce(),
    ) -> Option<Slot> {
        let (tx, mut rx) = oneshot::channel();
        self.lock().waiting.push_back(tx);
        self.admit();
        let slot = match rx.try_recv() {
            Ok(slot) => slot,
            Err(_) => {
                on_wait();
                loop {
                    tokio::select! {
                        biased;
                        _ = cancel.changed() => return None,
                        slot = &mut rx => break slot.ok()?,
                        _ = tokio::time::sleep(LOOK_AGAIN) => self.admit(),
                    }
                }
            }
        };
        let (held, hold) = (Arc::downgrade(&slot.0), self.hold);
        tokio::spawn(async move {
            tokio::time::sleep(hold).await;
            if let Some(held) = held.upgrade() {
                held.release();
            }
        });
        Some(slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    const LONG: Duration = Duration::from_secs(600);

    fn never() -> (watch::Sender<bool>, watch::Receiver<bool>) {
        watch::channel(false)
    }

    /// Waits until `n` are in line.
    async fn in_line(queue: &Queue, n: usize) {
        while queue.lock().waiting.len() != n {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    #[tokio::test]
    async fn setups_run_in_the_order_they_came() {
        let queue = Queue::new(LONG, || 1);
        let (_keep, mut cancel) = never();
        let first = queue.acquire(&mut cancel, || panic!("no wait")).await;
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut runs = Vec::new();
        for i in 0..4 {
            let (queue, order) = (queue.clone(), order.clone());
            runs.push(tokio::spawn({
                let queue = queue.clone();
                async move {
                    let (_keep, mut cancel) = never();
                    let _slot = queue.acquire(&mut cancel, || {}).await.unwrap();
                    order.lock().unwrap().push(i);
                    tokio::task::yield_now().await;
                }
            }));
            in_line(&queue, i + 1).await;
        }
        assert!(order.lock().unwrap().is_empty());
        drop(first);
        for run in runs {
            run.await.unwrap();
        }
        assert_eq!(*order.lock().unwrap(), [0, 1, 2, 3]);
        assert_eq!(queue.lock().active, 0);
    }

    #[tokio::test]
    async fn one_cancelled_in_line_takes_no_slot() {
        let queue = Queue::new(LONG, || 1);
        let (_keep, mut cancel) = never();
        let first = queue.acquire(&mut cancel, || {}).await.unwrap();
        let (stop, mut stopped) = never();
        let waiting = tokio::spawn({
            let queue = queue.clone();
            async move { queue.acquire(&mut stopped, || {}).await.is_none() }
        });
        in_line(&queue, 1).await;
        stop.send(true).unwrap();
        assert!(waiting.await.unwrap());
        drop(first);
        assert_eq!(queue.lock().active, 0);
        assert!(queue
            .acquire(&mut cancel, || panic!("no wait"))
            .await
            .is_some());
    }

    #[tokio::test]
    async fn a_long_setup_lets_the_next_one_in_and_counts_once() {
        let queue = Queue::new(Duration::from_millis(30), || 1);
        let (_keep, mut cancel) = never();
        let long = queue.acquire(&mut cancel, || {}).await.unwrap();
        let waited = AtomicUsize::new(0);
        let next = queue
            .acquire(&mut cancel, || {
                waited.fetch_add(1, Ordering::SeqCst);
            })
            .await;
        assert_eq!(waited.load(Ordering::SeqCst), 1);
        assert!(next.is_some());
        drop(next);
        drop(long);
        assert_eq!(queue.lock().active, 0);
    }
}
