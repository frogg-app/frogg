//! What a sandbox's requests have cost, against its limit. A request holds what it could cost
//! at most before it is sent, so requests at the same time cannot pass the limit together.

use std::sync::Mutex;

use super::models::Price;
use super::policy::Checked;

/// Below this an answer is cut off before it is useful.
const MIN_OUTPUT: u64 = 2_048;
/// The most any model here writes in one answer.
const MAX_OUTPUT: u64 = 128_000;

/// Told the amounts spent and held, in the order they change.
type Changed = Box<dyn Fn(f64, f64) + Send + Sync>;

pub struct Ledger {
    limit: Option<f64>,
    amounts: Mutex<Amounts>,
    changed: Changed,
}

struct Amounts {
    spent: f64,
    held: f64,
}

impl Ledger {
    pub fn new(limit: Option<f64>, spent: f64, changed: Changed) -> Self {
        Self {
            limit,
            amounts: Mutex::new(Amounts { spent, held: 0.0 }),
            changed,
        }
    }

    #[cfg(test)]
    pub fn spent(&self) -> f64 {
        self.lock().spent
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Amounts> {
        self.amounts.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Holds the most this request can cost. Returns that amount and, close to the limit, the
    /// lower number of output tokens the request must be sent with.
    pub fn hold(
        &self,
        checked: &Checked,
        body_bytes: usize,
        price: &Price,
    ) -> Result<(f64, Option<u64>), String> {
        // At least three characters a token, all of it written to the cache, and the dearer
        // long-prompt rates when it is that long.
        let prompt = body_bytes as u64 / 3 + checked.media_tokens;
        let rates = price.rates(prompt);
        let write = if checked.long_cache {
            rates.write_long
        } else {
            rates.write
        };
        let input = prompt as f64 * write / 1e6;
        let asked = checked.max_output.unwrap_or(MAX_OUTPUT).min(MAX_OUTPUT);
        let cost = |tokens: u64| tokens as f64 * rates.output / 1e6;
        let mut amounts = self.lock();
        let Some(limit) = self.limit else {
            let hold = input + cost(asked);
            amounts.held += hold;
            (self.changed)(amounts.spent, amounts.held);
            return Ok((hold, None));
        };
        let left = limit - amounts.spent - amounts.held - input;
        // Half of what is left, so one long answer does not lock out the requests beside it.
        let affordable = |usd: f64| (usd.max(0.0) * 1e6 / rates.output) as u64;
        let output = match affordable(left / 2.0) {
            half if half >= asked.min(MIN_OUTPUT * 2) => asked.min(half),
            _ => asked.min(affordable(left)),
        };
        if left <= 0.0 || output < asked.min(MIN_OUTPUT) {
            return Err(format!(
                "The spending limit of ${limit:.2} for this sandbox is reached"
            ));
        }
        let hold = input + cost(output);
        amounts.held += hold;
        (self.changed)(amounts.spent, amounts.held);
        let cap = (checked.max_output != Some(output)).then_some(output);
        Ok((hold, cap))
    }

    /// Replaces a hold with what the request really cost.
    pub fn settle(&self, hold: f64, cost: f64) {
        let mut amounts = self.lock();
        amounts.held = (amounts.held - hold).max(0.0);
        amounts.spent += cost;
        // Still locked, so a later amount is never written before an earlier one.
        (self.changed)(amounts.spent, amounts.held);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guests::models::{price, Api};
    use serde_json::json;

    fn asking(max_output: Option<u64>) -> Checked {
        Checked {
            path: String::new(),
            body: json!({}),
            model: "claude-opus-5-6".into(),
            stream: true,
            billable: true,
            max_output,
            media_tokens: 0,
            long_cache: false,
            beta: None,
        }
    }

    #[test]
    fn requests_together_stay_under_the_limit() {
        let price = price(Api::Anthropic, "claude-opus-5-6").unwrap();
        let ledger = Ledger::new(Some(5.0), 0.0, Box::new(|_, _| {}));
        let mut held = 0.0;
        let mut sent = 0;
        while let Ok((hold, _)) = ledger.hold(&asking(Some(128_000)), 4_000, &price) {
            held += hold;
            sent += 1;
        }
        assert!(sent > 3 && held <= 5.0, "{sent} {held}");
    }

    #[test]
    fn a_spent_limit_refuses_and_a_near_one_shortens() {
        let price = price(Api::Anthropic, "claude-opus-5-6").unwrap();
        let ledger = Ledger::new(Some(1.0), 0.9, Box::new(|_, _| {}));
        let (hold, cap) = ledger.hold(&asking(Some(128_000)), 40, &price).unwrap();
        assert!(cap.unwrap() < 5_000 && hold <= 0.1);
        ledger.settle(hold, 0.1);
        let error = ledger.hold(&asking(Some(100)), 40, &price).unwrap_err();
        assert!(error.contains("$1.00"));
        let open = Ledger::new(None, 50.0, Box::new(|_, _| {}));
        assert_eq!(open.hold(&asking(Some(9)), 40, &price).unwrap().1, None);
    }

    #[test]
    fn a_document_holds_the_whole_window() {
        let price = price(Api::Anthropic, "claude-opus-5-6").unwrap();
        let ledger = Ledger::new(Some(3.0), 0.0, Box::new(|_, _| {}));
        let mut document = asking(Some(100));
        document.media_tokens = 1_000_000;
        assert!(ledger.hold(&document, 40, &price).is_err());
    }

    #[test]
    fn amounts_are_told_in_order_and_with_what_is_held() {
        let price = price(Api::Anthropic, "claude-opus-5-6").unwrap();
        let told = std::sync::Arc::new(Mutex::new(Vec::new()));
        let log = told.clone();
        let tell = move |spent, held| log.lock().unwrap().push((spent, held));
        let ledger = Ledger::new(None, 0.0, Box::new(tell));
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..50 {
                        let (hold, _) = ledger.hold(&asking(Some(100)), 40, &price).unwrap();
                        ledger.settle(hold, 0.01);
                    }
                });
            }
        });
        let told = told.lock().unwrap();
        assert!(told.windows(2).all(|w| w[0].0 <= w[1].0));
        assert!(told[0].1 > 0.0 && told.last().unwrap().1 < 1e-9);
    }
}
