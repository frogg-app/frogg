//! What a sandbox's requests have cost, against its limit. A request holds what it could cost
//! at most before it is sent, so requests at the same time cannot pass the limit together.

use std::sync::Mutex;

use super::models::Price;
use super::policy::Checked;

/// Below this an answer is cut off before it is useful.
const MIN_OUTPUT: u64 = 2_048;
/// The most any model here writes in one answer.
const MAX_OUTPUT: u64 = 128_000;

type Changed = Box<dyn Fn(f64) + Send + Sync>;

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
        // About four characters a token, and the dearer long-prompt rates when it is that long.
        let prompt = body_bytes as u64 / 4;
        let rates = price.rates(prompt);
        let input = prompt as f64 * rates.input / 1e6;
        let asked = checked.max_output.unwrap_or(MAX_OUTPUT).min(MAX_OUTPUT);
        let cost = |tokens: u64| tokens as f64 * rates.output / 1e6;
        let mut amounts = self.lock();
        let Some(limit) = self.limit else {
            let hold = input + cost(asked);
            amounts.held += hold;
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
        let cap = (checked.max_output != Some(output)).then_some(output);
        Ok((hold, cap))
    }

    /// Replaces a hold with what the request really cost.
    pub fn settle(&self, hold: f64, cost: f64) {
        let spent = {
            let mut amounts = self.lock();
            amounts.held = (amounts.held - hold).max(0.0);
            amounts.spent += cost;
            amounts.spent
        };
        if cost > 0.0 {
            (self.changed)(spent);
        }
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
            beta: None,
        }
    }

    #[test]
    fn requests_together_stay_under_the_limit() {
        let price = price(Api::Anthropic, "claude-opus-5-6").unwrap();
        let ledger = Ledger::new(Some(5.0), 0.0, Box::new(|_| {}));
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
        let ledger = Ledger::new(Some(1.0), 0.9, Box::new(|_| {}));
        let (hold, cap) = ledger.hold(&asking(Some(128_000)), 40, &price).unwrap();
        assert!(cap.unwrap() < 5_000 && hold <= 0.1);
        ledger.settle(hold, 0.1);
        let error = ledger.hold(&asking(Some(100)), 40, &price).unwrap_err();
        assert!(error.contains("$1.00"));
        let open = Ledger::new(None, 50.0, Box::new(|_| {}));
        assert_eq!(open.hold(&asking(Some(9)), 40, &price).unwrap().1, None);
    }
}
