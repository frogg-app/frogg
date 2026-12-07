//! Messages steered into a running turn that the agent has not picked up yet.
//!
//! The daemon has no queue: a send while a turn runs is recorded as a `user_message` row at once
//! (stamped with the running turn's id) and handed to the provider, which reads it at its next
//! boundary. Nothing tells clients when that happens, so a row counts as queued while:
//!
//! - the agent is running,
//! - it joined a turn already under way (an earlier row carries the same `turnId`), so it is
//!   not the message that started the turn, and
//! - nothing but user messages follows it (no reply, reasoning or tool call yet).
//!
//! The first agent output after it, or the turn ending, settles it into a normal bubble.

use std::collections::HashSet;

use leptos::prelude::*;

use crate::state::timeline::Row;

/// The open chat's queued rows, by render uid.
#[derive(Clone, Copy)]
pub struct QueuedRows(pub Memo<HashSet<u64>>);

/// Indexes of the queued rows, given each row as (is a user message, turn id).
fn queued_in(rows: &[(bool, Option<&str>)], running: bool) -> Vec<usize> {
    if !running {
        return Vec::new();
    }
    // Only the trailing run of user messages can still be waiting.
    let start = rows
        .iter()
        .rposition(|(user, _)| !user)
        .map_or(0, |i| i + 1);
    (start..rows.len())
        .filter(|&i| {
            rows[i]
                .1
                .is_some_and(|turn| rows[..i].iter().any(|(_, t)| *t == Some(turn)))
        })
        .collect()
}

/// [`queued_in`] over the chat's rows, as render uids. Reads entries untracked: a row's kind and
/// turn never change, and new rows arrive through the list signal.
pub fn queued_uids(rows: &[Row], running: bool) -> HashSet<u64> {
    if !running {
        return HashSet::new();
    }
    let shape: Vec<(bool, Option<String>)> = rows
        .iter()
        .map(|r| {
            r.entry
                .with_untracked(|e| (e.kind() == "user_message", e.turn_id.clone()))
        })
        .collect();
    let shape: Vec<(bool, Option<&str>)> = shape.iter().map(|(u, t)| (*u, t.as_deref())).collect();
    queued_in(&shape, true)
        .into_iter()
        .map(|i| rows[i].uid)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::timeline::Entry;
    use serde_json::json;

    fn row(kind: &str, turn: Option<&str>) -> Entry {
        Entry {
            seq_start: 0,
            seq_end: 0,
            turn_id: turn.map(str::to_owned),
            timestamp: None,
            item: json!({ "type": kind, "text": "x" }),
        }
    }

    fn q(rows: &[Entry], running: bool) -> Vec<usize> {
        let shape: Vec<(bool, Option<&str>)> = rows
            .iter()
            .map(|e| (e.kind() == "user_message", e.turn_id.as_deref()))
            .collect();
        queued_in(&shape, running)
    }

    #[test]
    fn steer_waits_until_the_agent_replies() {
        let mut rows = vec![
            row("user_message", Some("t1")),
            row("assistant_message", Some("t1")),
            row("user_message", Some("t1")),
        ];
        assert_eq!(q(&rows, true), vec![2]);
        rows.push(row("tool_call", Some("t1")));
        assert!(q(&rows, true).is_empty());
    }

    #[test]
    fn the_turn_starting_message_is_not_queued() {
        let rows = vec![
            row("user_message", Some("t1")),
            row("assistant_message", Some("t1")),
            row("user_message", Some("t2")),
        ];
        assert!(q(&rows, true).is_empty());
    }

    #[test]
    fn a_steer_before_any_output_is_queued() {
        let rows = vec![
            row("user_message", Some("t1")),
            row("user_message", Some("t1")),
            row("user_message", Some("t1")),
        ];
        assert_eq!(q(&rows, true), vec![1, 2]);
    }

    #[test]
    fn nothing_is_queued_once_the_turn_ends() {
        let rows = vec![
            row("user_message", Some("t1")),
            row("assistant_message", Some("t1")),
            row("user_message", Some("t1")),
        ];
        assert!(q(&rows, false).is_empty());
    }

    #[test]
    fn rows_without_a_turn_id_are_never_queued() {
        let rows = vec![row("assistant_message", None), row("user_message", None)];
        assert!(q(&rows, true).is_empty());
    }

    #[test]
    fn earlier_answered_steers_stay_normal() {
        let rows = vec![
            row("user_message", Some("t1")),
            row("reasoning", Some("t1")),
            row("user_message", Some("t1")),
            row("assistant_message", Some("t1")),
            row("user_message", Some("t1")),
        ];
        assert_eq!(q(&rows, true), vec![4]);
    }
}
