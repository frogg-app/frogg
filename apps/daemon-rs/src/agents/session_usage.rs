//! What a whole session has spent (`session-usage.ts`): `sessionUsage` in the agent record.
//!
//! Token counts arrive per turn and add up. Cost does not: every provider reports a running
//! `totalCostUsd` (Claude per process, OpenCode and Pi per session), so a turn spent the
//! increase since the last report, and a smaller figure than last time means the run
//! restarted and all of it is new.

use serde_json::{json, Map, Value};

const KEY: &str = "sessionUsage";
/// The provider's last running cost; stored, never sent to clients.
const LAST_COST: &str = "lastReportedCostUsd";

fn finite(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| *n >= 0.0)
}

/// Whole numbers stay integers on disk and on the wire.
fn number(n: f64) -> Value {
    if n.fract() == 0.0 && n < 9e15 {
        json!(n as u64)
    } else {
        json!(n)
    }
}

/// Adds a completed turn to the record's totals and returns what that turn cost, when the
/// provider reported a cost.
pub fn add_turn(record: &mut Map<String, Value>, usage: Option<&Value>) -> Option<f64> {
    let mut total = record
        .get(KEY)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let reported = |key: &str| finite(usage.and_then(|u| u.get(key)));
    for key in ["inputTokens", "cachedInputTokens", "outputTokens"] {
        let sum = finite(total.get(key)).unwrap_or(0.0) + reported(key).unwrap_or(0.0);
        total.insert(key.into(), number(sum));
    }
    let spent = reported("totalCostUsd").map(|cost| {
        let spent = match finite(total.get(LAST_COST)) {
            Some(last) if cost >= last => cost - last,
            _ => cost,
        };
        let sum = finite(total.get("totalCostUsd")).unwrap_or(0.0) + spent;
        total.insert("totalCostUsd".into(), json!(sum));
        total.insert(LAST_COST.into(), json!(cost));
        spent
    });
    let turns = finite(total.get("turns")).unwrap_or(0.0) + 1.0;
    total.insert("turns".into(), number(turns));
    record.insert(KEY.into(), Value::Object(total));
    spent
}

/// Earlier Rust daemons booked costs without noting the last figure here, only in
/// `lastUsage`. Taking it from there keeps the next turn from booking that spend again.
pub fn restore(record: &mut Map<String, Value>) {
    let Some(cost) = finite(record.get("lastUsage").and_then(|u| u.get("totalCostUsd"))) else {
        return;
    };
    let total = record.entry(KEY).or_insert_with(|| json!({ "turns": 0 }));
    let Some(total) = total.as_object_mut() else {
        return;
    };
    if finite(total.get(LAST_COST)).unwrap_or(-1.0) < cost {
        total.insert(LAST_COST.into(), json!(cost));
    }
}

/// The shape clients get; `None` until a turn was recorded.
pub fn wire(usage: &Value) -> Option<Value> {
    let mut out = usage.as_object()?.clone();
    finite(out.get("turns")).filter(|turns| *turns > 0.0)?;
    out.remove(LAST_COST);
    for key in ["inputTokens", "cachedInputTokens", "outputTokens"] {
        out.entry(key).or_insert(json!(0));
    }
    Some(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn a_running_cost_books_only_its_increase() {
        let mut r = Map::new();
        let turn = |r: &mut _, cost: f64| {
            add_turn(
                r,
                Some(&json!({ "inputTokens": 10, "outputTokens": 2, "totalCostUsd": cost })),
            )
            .unwrap()
        };
        assert_eq!(turn(&mut r, 1.0), 1.0);
        assert_eq!(turn(&mut r, 1.5), 0.5);
        assert_eq!(turn(&mut r, 1.5), 0.0);
        // The provider restarted: its count began again.
        assert_eq!(turn(&mut r, 0.25), 0.25);
        // A turn without figures still counts as a turn.
        assert_eq!(add_turn(&mut r, None), None);
        assert_eq!(turn(&mut r, 0.5), 0.25);
        assert_eq!(
            wire(&r["sessionUsage"]).unwrap(),
            json!({ "inputTokens": 50, "cachedInputTokens": 0, "outputTokens": 10,
                    "totalCostUsd": 2.0, "turns": 6 })
        );
    }

    #[test]
    fn a_record_from_before_does_not_book_its_spend_again() {
        let mut r = record(json!({ "lastUsage": { "totalCostUsd": 8.0 } }));
        restore(&mut r);
        assert_eq!(wire(&r["sessionUsage"]), None);
        assert_eq!(
            add_turn(&mut r, Some(&json!({ "totalCostUsd": 8.5 }))),
            Some(0.5)
        );

        let mut r = record(json!({ "lastUsage": { "totalCostUsd": 8.0 },
            "sessionUsage": { "turns": 3, "totalCostUsd": 5.0, "lastReportedCostUsd": 5.0 } }));
        restore(&mut r);
        assert_eq!(
            add_turn(&mut r, Some(&json!({ "totalCostUsd": 9.0 }))),
            Some(1.0)
        );
        let mut r = record(json!({ "lastUsage": { "inputTokens": 1 } }));
        restore(&mut r);
        assert!(!r.contains_key("sessionUsage"));
    }
}
