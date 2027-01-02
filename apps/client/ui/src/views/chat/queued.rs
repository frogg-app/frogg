//! Messages steered into a running turn that the agent has not picked up yet.
//!
//! The daemon has no queue: a send while a turn runs is recorded as a `user_message` row at once
//! (stamped with the running turn's id) and handed to the provider, which reads it at its next
//! boundary. Nothing tells clients when that happens, so a row counts as queued while:
//!
//! - the agent is running,
//! - it joined a turn already under way (an earlier row carries the same `turnId`), so it is
//!   not the message that started the turn, and
//! - nothing but user messages follows it, or only the tail of output already streaming when it
//!   was sent (see [`queued_in`]).
//!
//! The first agent output after it, or the turn ending, settles it into a normal bubble.

use std::collections::HashSet;

use leptos::prelude::*;

use crate::state::timeline::Row;

/// The open chat's queued rows, by render uid.
#[derive(Clone, Copy)]
pub struct QueuedRows(pub Memo<HashSet<u64>>);

/// Whether `kind` is streamed text that can keep arriving across a steer.
fn streams(kind: &str) -> bool {
    matches!(kind, "assistant_message" | "reasoning")
}

/// Indexes of the queued rows, given each row as (kind, turn id).
///
/// A reply or reasoning block already streaming when the message was sent keeps streaming after
/// it, and lands as a new row below it. That first row counts as the tail of the earlier output,
/// not as a response, when it has the same kind as the output just before the queued run; only
/// the row after it (or a tool call) settles the message.
fn queued_in(rows: &[(&str, Option<&str>)], running: bool) -> Vec<usize> {
    if !running {
        return Vec::new();
    }
    let user = |i: usize| rows[i].0 == "user_message";
    let joined = |i: usize| {
        rows[i]
            .1
            .is_some_and(|turn| rows[..i].iter().any(|(_, t)| *t == Some(turn)))
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        if !user(i) {
            i += 1;
            continue;
        }
        // A run of user messages [i, end), with `before` the agent row above it.
        let end = (i..rows.len()).find(|&j| !user(j)).unwrap_or(rows.len());
        let before = i.checked_sub(1).map(|b| rows[b].0);
        let after: Vec<&str> = rows[end..]
            .iter()
            .map(|r| r.0)
            .filter(|k| *k != "user_message")
            .collect();
        let answered = match after.as_slice() {
            [] => false,
            [first] => !(streams(first) && before == Some(*first)),
            _ => true,
        };
        if !answered {
            out.extend((i..end).filter(|&j| joined(j)));
        }
        i = end;
    }
    out
}

/// [`queued_in`] over the chat's rows, as render uids. Reads entries untracked: a row's kind and
/// turn never change, and new rows arrive through the list signal.
pub fn queued_uids(rows: &[Row], running: bool) -> HashSet<u64> {
    if !running {
        return HashSet::new();
    }
    let shape: Vec<(String, Option<String>)> = rows
        .iter()
        .map(|r| {
            r.entry.with_untracked(|e| {
                // A message to a person is not steered: the agent gets it with the next prompt.
                let to_people = e.item.get("toPeople") == Some(&serde_json::Value::Bool(true));
                let turn = e.turn_id.clone().filter(|_| !to_people);
                (e.kind().to_owned(), turn)
            })
        })
        .collect();
    let shape: Vec<(&str, Option<&str>)> = shape
        .iter()
        .map(|(k, t)| (k.as_str(), t.as_deref()))
        .collect();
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
        let shape: Vec<(&str, Option<&str>)> = rows
            .iter()
            .map(|e| (e.kind(), e.turn_id.as_deref()))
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
    fn a_reply_already_streaming_does_not_clear_it() {
        let mut rows = vec![
            row("user_message", Some("t1")),
            row("assistant_message", Some("t1")),
            row("user_message", Some("t1")),
            // The reply that was mid-stream when the message was sent carries on below it.
            row("assistant_message", Some("t1")),
        ];
        assert_eq!(q(&rows, true), vec![2]);
        rows.push(row("tool_call", Some("t1")));
        assert!(q(&rows, true).is_empty());
    }

    #[test]
    fn a_different_kind_of_output_settles_it() {
        let rows = vec![
            row("user_message", Some("t1")),
            row("tool_call", Some("t1")),
            row("user_message", Some("t1")),
            row("assistant_message", Some("t1")),
        ];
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
