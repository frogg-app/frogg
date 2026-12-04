// Groups hits so a post plus its follow-up screenshots fire once. Each post or thread reply pushes the
// deadline out by `debounce`, capped at `max_wait` after the first; a mention makes it due now.
// Time is passed in, so tests need no clock.

use crate::filter::{Hit, Trigger};
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq, Eq)]
pub struct Batch {
    /// The most urgent trigger in the batch (mention > reaction > thread > post).
    pub trigger: Trigger,
    pub hits: Vec<Hit>,
}

#[derive(Debug)]
pub struct Debouncer {
    debounce: Duration,
    max_wait: Duration,
    first: Option<Instant>,
    due: Option<Instant>,
    hits: Vec<Hit>,
}

impl Debouncer {
    pub fn new(debounce: Duration, max_wait: Duration) -> Self {
        Debouncer {
            debounce,
            max_wait: max_wait.max(debounce),
            first: None,
            due: None,
            hits: Vec::new(),
        }
    }

    pub fn push(&mut self, hit: Hit, now: Instant) {
        let first = *self.first.get_or_insert(now);
        // Mentions and answer clicks are deliberate; they don't wait.
        let next = if hit.trigger >= Trigger::Reaction {
            now
        } else {
            (now + self.debounce).min(first + self.max_wait)
        };
        // A pending mention stays due now; a later post must not delay it.
        self.due = Some(match self.due {
            Some(d) if d <= now => d,
            _ => next,
        });
        self.hits.push(hit);
    }

    pub fn due(&self) -> Option<Instant> {
        self.due
    }

    pub fn take(&mut self, now: Instant) -> Option<Batch> {
        if self.due? > now {
            return None;
        }
        self.first = None;
        self.due = None;
        let hits = std::mem::take(&mut self.hits);
        let trigger = hits.iter().map(|h| h.trigger).max()?;
        Some(Batch { trigger, hits })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    fn hit(trigger: Trigger, id: u32) -> Hit {
        Hit {
            trigger,
            channel_id: "c".into(),
            message_id: id.to_string(),
            triaged: true,
            burst: "c".into(),
        }
    }

    #[test]
    fn empty_never_due() {
        let mut d = Debouncer::new(20 * S, 90 * S);
        assert_eq!(d.due(), None);
        assert_eq!(d.take(Instant::now()), None);
    }

    #[test]
    fn follow_ups_extend_and_group() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(20 * S, 90 * S);
        d.push(hit(Trigger::Post, 1), t0);
        assert_eq!(d.due(), Some(t0 + 20 * S));
        d.push(hit(Trigger::Post, 2), t0 + 10 * S);
        assert_eq!(d.due(), Some(t0 + 30 * S));
        assert_eq!(d.take(t0 + 29 * S), None);
        let b = d.take(t0 + 30 * S).unwrap();
        assert_eq!(b.trigger, Trigger::Post);
        assert_eq!(b.hits.len(), 2);
        assert_eq!(d.due(), None);
    }

    #[test]
    fn steady_stream_capped_by_max_wait() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(20 * S, 60 * S);
        for i in 0..10 {
            d.push(hit(Trigger::ThreadReply, i), t0 + i * 10 * S);
        }
        assert_eq!(d.due(), Some(t0 + 60 * S));
    }

    #[test]
    fn mention_is_immediate_and_not_delayed_by_later_posts() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(20 * S, 90 * S);
        d.push(hit(Trigger::Post, 1), t0);
        d.push(hit(Trigger::Mention, 2), t0 + 5 * S);
        assert_eq!(d.due(), Some(t0 + 5 * S));
        d.push(hit(Trigger::Post, 3), t0 + 6 * S);
        assert_eq!(d.due(), Some(t0 + 5 * S));
        let b = d.take(t0 + 6 * S).unwrap();
        assert_eq!(b.trigger, Trigger::Mention);
        assert_eq!(b.hits.len(), 3);
    }

    #[test]
    fn window_restarts_after_take() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(20 * S, 30 * S);
        d.push(hit(Trigger::Post, 1), t0);
        d.take(t0 + 20 * S).unwrap();
        d.push(hit(Trigger::Post, 2), t0 + 100 * S);
        assert_eq!(d.due(), Some(t0 + 120 * S));
    }

    #[test]
    fn zero_debounce_fires_at_once() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(Duration::ZERO, Duration::ZERO);
        d.push(hit(Trigger::Post, 1), t0);
        assert!(d.take(t0).is_some());
    }
}
