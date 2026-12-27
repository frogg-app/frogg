//! Timeline entries for `fetch_agent_timeline_response`: the canonical rows and
//! the projected view that merges streamed text chunks, after
//! `projectTimelineRows` in `agent/timeline-projection.ts` (assistant and
//! reasoning merges; tool-call lifecycle collapse by `callId`).

use std::borrow::Cow;
use std::collections::HashMap;

use serde_json::{json, Value};

use crate::store::timeline::Row;

#[derive(Debug, Clone)]
pub struct Entry {
    pub item: Value,
    pub turn_id: Option<String>,
    pub timestamp: String,
    pub seq_start: i64,
    pub seq_end: i64,
    pub ranges: Vec<(i64, i64)>,
    pub collapsed: Vec<&'static str>,
}

impl Entry {
    pub fn to_payload(&self, provider: &str) -> Value {
        let mut out = json!({
            "provider": provider,
            "item": self.item,
            "timestamp": self.timestamp,
            "seqStart": self.seq_start,
            "seqEnd": self.seq_end,
            "sourceSeqRanges": self.ranges.iter()
                .map(|(s, e)| json!({ "startSeq": s, "endSeq": e })).collect::<Vec<_>>(),
            "collapsed": self.collapsed,
        });
        if let Some(turn) = &self.turn_id {
            out["turnId"] = json!(turn);
        }
        out
    }
}

fn kind(item: &Value) -> &str {
    item.get("type").and_then(Value::as_str).unwrap_or("")
}

pub fn canonical(rows: &[Row]) -> Vec<Entry> {
    rows.iter()
        .map(|row| Entry {
            item: row.item.clone(),
            turn_id: row.turn_id.clone(),
            timestamp: row.timestamp.clone(),
            seq_start: row.seq,
            seq_end: row.seq,
            ranges: vec![(row.seq, row.seq)],
            collapsed: Vec::new(),
        })
        .collect()
}

/// A projected entry still pointing into its rows, so that projecting a long history copies none
/// of it: only the entries a page keeps are built ([`Draft::build`]).
#[derive(Debug, Clone)]
struct Draft<'a> {
    /// The row that opened it, for its turn and time.
    first: &'a Row,
    item: &'a Value,
    /// The merged text, once a second chunk joined.
    text: Option<String>,
    seq_start: i64,
    seq_end: i64,
    ranges: Vec<(i64, i64)>,
    collapsed: Vec<&'static str>,
}

impl<'a> Draft<'a> {
    fn new(row: &'a Row) -> Self {
        Self {
            first: row,
            item: &row.item,
            text: None,
            seq_start: row.seq,
            seq_end: row.seq,
            ranges: vec![(row.seq, row.seq)],
            collapsed: Vec::new(),
        }
    }

    fn absorb(&mut self, row_seq: i64, kind: &'static str) {
        self.seq_end = self.seq_end.max(row_seq);
        match self.ranges.last_mut() {
            Some(last) if row_seq <= last.1 + 1 => last.1 = last.1.max(row_seq),
            _ => self.ranges.push((row_seq, row_seq)),
        }
        if !self.collapsed.contains(&kind) {
            self.collapsed.push(kind);
        }
    }

    fn build(self) -> Entry {
        let mut item = self.item.clone();
        if let Some(text) = self.text {
            item["text"] = Value::String(text);
        }
        Entry {
            item,
            turn_id: self.first.turn_id.clone(),
            timestamp: self.first.timestamp.clone(),
            seq_start: self.seq_start,
            seq_end: self.seq_end,
            ranges: self.ranges,
            collapsed: self.collapsed,
        }
    }
}

fn text_of(item: &Value) -> &str {
    item.get("text").and_then(Value::as_str).unwrap_or("")
}

fn drafts(rows: &[Row]) -> Vec<Draft<'_>> {
    let mut out: Vec<Draft> = Vec::new();
    // Where each tool call is in `out`. Ids are strings; anything else compares by its JSON.
    let mut calls: HashMap<Cow<str>, usize> = HashMap::new();
    for row in rows {
        let item_kind = kind(&row.item);
        // Tool calls: a later row for the same callId replaces the earlier one.
        if item_kind == "tool_call" {
            if let Some(call) = row.item.get("callId") {
                let key = match call.as_str() {
                    Some(id) => Cow::Borrowed(id),
                    None => Cow::Owned(format!("\u{0}{call}")),
                };
                if let Some(&i) = calls.get(&key) {
                    out[i].item = &row.item;
                    out[i].absorb(row.seq, "tool_lifecycle");
                    continue;
                }
                calls.insert(key, out.len());
            }
        }
        let merge_kind = match item_kind {
            "assistant_message" => Some("assistant_merge"),
            "reasoning" => Some("reasoning_merge"),
            _ => None,
        };
        if let (Some(merge), Some(last)) = (merge_kind, out.last_mut()) {
            // `mergeAssistantChunks`: adjacent rows of one turn, and for
            // assistant text one message (a later chunk without an id joins).
            let other_message = merge == "assistant_merge"
                && row.item.get("messageId").is_some_and(|m| !m.is_null())
                && last.item.get("messageId") != row.item.get("messageId");
            if kind(last.item) == item_kind
                && last.first.turn_id == row.turn_id
                && last.seq_end + 1 == row.seq
                && !other_message
            {
                let item = last.item;
                last.text
                    .get_or_insert_with(|| text_of(item).to_owned())
                    .push_str(text_of(&row.item));
                last.absorb(row.seq, merge);
                continue;
            }
        }
        out.push(Draft::new(row));
    }
    out
}

pub fn projected(rows: &[Row]) -> Vec<Entry> {
    drafts(rows).into_iter().map(Draft::build).collect()
}

/// The projected entry of one tool call, built from its own rows.
pub fn tool_call(rows: &[Row], call_id: &str) -> Option<Entry> {
    let mut found: Option<Draft> = None;
    for row in rows.iter().filter(|r| {
        kind(&r.item) == "tool_call"
            && r.item.get("callId").and_then(Value::as_str) == Some(call_id)
    }) {
        match &mut found {
            Some(d) => {
                d.item = &row.item;
                d.absorb(row.seq, "tool_lifecycle");
            }
            None => found = Some(Draft::new(row)),
        }
    }
    found.map(Draft::build)
}

/// One page of the projected view (`selectProjectedTimelinePage`).
#[derive(Debug, Default)]
pub struct Page {
    pub entries: Vec<Entry>,
    pub start_seq: Option<i64>,
    pub end_seq: Option<i64>,
    pub has_older: bool,
    pub has_newer: bool,
}

/// `shouldUseFullTimelineForProjectedPage`: whether a page fetched with a
/// canonical row limit has to be projected from the whole timeline instead
/// (a tool call's lifecycle, or a merged text run cut at a page edge).
pub fn needs_full_timeline(rows: &[Row], has_older: bool, has_newer: bool, limit: usize) -> bool {
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
        return false;
    };
    if rows.iter().any(|r| kind(&r.item) == "tool_call") {
        return true;
    }
    let text_run = |row: &Row| matches!(kind(&row.item), "assistant_message" | "reasoning");
    if (has_older && text_run(first)) || (has_newer && text_run(last)) {
        return true;
    }
    if !has_newer || limit == 0 {
        return false;
    }
    drafts(rows).len() < limit
}

fn bounds_of<'a>(entries: impl Iterator<Item = &'a Draft<'a>>) -> (i64, i64) {
    entries.fold((i64::MAX, i64::MIN), |(lo, hi), e| {
        (lo.min(e.seq_start), hi.max(e.seq_end))
    })
}

fn first_source_seq_in(entry: &Draft, start: i64, end: i64) -> Option<i64> {
    entry.ranges.iter().find_map(|&(s, e)| {
        let first = s.max(start);
        (first <= e.min(end)).then_some(first)
    })
}

/// `selectProjectedTimelinePage` over `rows` (the control page, or the whole
/// timeline when [`needs_full_timeline`]), with the timeline's window bounds.
/// `limit` counts projected entries; 0 is everything.
pub fn select_page(
    rows: &[Row],
    (min_seq, max_seq): (i64, i64),
    direction: &str,
    cursor_seq: Option<i64>,
    limit: usize,
) -> Page {
    let all = drafts(rows);
    if all.is_empty() {
        return match direction {
            "after" => {
                let cursor = cursor_seq.unwrap_or(min_seq - 1);
                Page {
                    has_older: cursor >= min_seq,
                    has_newer: cursor < max_seq,
                    ..Page::default()
                }
            }
            "before" => {
                let cursor = cursor_seq.unwrap_or(max_seq + 1);
                Page {
                    has_older: cursor > min_seq,
                    has_newer: cursor <= max_seq,
                    ..Page::default()
                }
            }
            _ => Page::default(),
        };
    }
    match direction {
        "after" => {
            let start = min_seq.max(cursor_seq.unwrap_or(min_seq - 1) + 1);
            let mut eligible: Vec<(i64, usize)> = all
                .iter()
                .enumerate()
                .filter_map(|(i, e)| first_source_seq_in(e, start, max_seq).map(|f| (f, i)))
                .collect();
            eligible.sort();
            if limit > 0 {
                eligible.truncate(limit);
            }
            let mut picked: Vec<usize> = eligible.into_iter().map(|(_, i)| i).collect();
            picked.sort_unstable();
            let mut ranges: Vec<(i64, i64)> =
                picked.iter().flat_map(|&i| all[i].ranges.clone()).collect();
            ranges.sort();
            // The cursor advances only through source rows covered without a gap.
            let mut end = start - 1;
            let mut at = 0;
            for row in rows {
                if row.seq < start {
                    continue;
                }
                if row.seq > max_seq || row.seq != end + 1 {
                    break;
                }
                while ranges.get(at).is_some_and(|r| r.1 < row.seq) {
                    at += 1;
                }
                match ranges.get(at) {
                    Some(&(s, e)) if row.seq >= s && row.seq <= e => end = row.seq,
                    _ => break,
                }
            }
            let end_seq = (end >= start).then_some(end);
            let entries = if picked.is_empty() {
                Vec::new()
            } else {
                let mut all = all;
                let keep: std::collections::HashSet<usize> = picked.into_iter().collect();
                let mut i = 0;
                all.retain(|_| {
                    i += 1;
                    keep.contains(&(i - 1))
                });
                all.into_iter().map(Draft::build).collect::<Vec<_>>()
            };
            let end_seq = if entries.is_empty() { None } else { end_seq };
            Page {
                start_seq: end_seq.map(|_| start),
                has_older: start > min_seq,
                has_newer: end_seq.is_some_and(|e| e < max_seq),
                end_seq,
                entries,
            }
        }
        "before" => {
            let end = max_seq.min(cursor_seq.unwrap_or(max_seq + 1) - 1);
            if end < min_seq {
                return Page {
                    has_newer: end < max_seq,
                    ..Page::default()
                };
            }
            let mut eligible: Vec<Draft> = all.into_iter().filter(|e| e.seq_start <= end).collect();
            let total = eligible.len();
            if limit > 0 && limit < total {
                eligible.drain(..total - limit);
            }
            Page {
                start_seq: eligible.first().map(|e| e.seq_start),
                end_seq: Some(end),
                has_older: eligible.len() < total,
                has_newer: end < max_seq,
                entries: eligible.into_iter().map(Draft::build).collect(),
            }
        }
        _ => {
            // `selectTimelineWindowByProjectedLimit`: the last `limit` entries,
            // widened to every entry overlapping their canonical range.
            let take = if limit == 0 || limit >= all.len() {
                &all[..]
            } else {
                &all[all.len() - limit..]
            };
            let (mut lo, mut hi) = bounds_of(take.iter());
            let mut count = take.len();
            let mut selected: Vec<&Draft>;
            loop {
                selected = all
                    .iter()
                    .filter(|e| e.seq_start <= hi && e.seq_end >= lo)
                    .collect();
                let (nlo, nhi) = bounds_of(selected.iter().copied());
                if selected.len() == count && nlo == lo && nhi == hi {
                    break;
                }
                (lo, hi, count) = (nlo, nhi, selected.len());
            }
            Page {
                start_seq: Some(lo),
                end_seq: Some(hi),
                has_older: lo > min_seq,
                has_newer: false,
                entries: selected.into_iter().cloned().map(Draft::build).collect(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(seq: i64, item: Value) -> Row {
        Row {
            seq,
            timestamp: "t".into(),
            item,
            turn_id: Some("turn".into()),
            provider_message_id: None,
        }
    }

    #[test]
    fn merges_streamed_assistant_chunks() {
        let rows = vec![
            row(1, json!({"type":"user_message","text":"hi"})),
            row(2, json!({"type":"assistant_message","text":"hello "})),
            row(3, json!({"type":"assistant_message","text":"world"})),
        ];
        let entries = projected(&rows);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].item["text"], "hello world");
        assert_eq!((entries[1].seq_start, entries[1].seq_end), (2, 3));
        assert_eq!(entries[1].collapsed, vec!["assistant_merge"]);
        assert_eq!(canonical(&rows).len(), 3);
    }

    #[test]
    fn projected_pages_count_entries_and_keep_a_tool_lifecycle_whole() {
        let mut rows = vec![row(1, json!({"type":"user_message","text":"go"}))];
        let tool = |status: &str| json!({"type":"tool_call","callId":"c","status":status});
        rows.push(row(2, tool("running")));
        for seq in 3..=10 {
            rows.push(row(seq, json!({"type":"assistant_message","text":"x"})));
        }
        rows.push(row(11, tool("completed")));

        // Tail by projected entries: the prompt, the tool call, the merged text.
        let tail = select_page(&rows, (1, 11), "tail", None, 3);
        assert_eq!(tail.entries.len(), 3);
        assert_eq!((tail.start_seq, tail.end_seq), (Some(1), Some(11)));

        // After the last text row: the whole tool item, anchored at its first row.
        let after = select_page(&rows, (1, 11), "after", Some(10), 100);
        assert_eq!(after.entries.len(), 1);
        assert_eq!(after.entries[0].seq_start, 2);
        assert_eq!(after.entries[0].ranges, vec![(2, 2), (11, 11)]);
        assert_eq!((after.start_seq, after.end_seq), (Some(11), Some(11)));
        assert!(needs_full_timeline(&rows[9..], true, false, 100));
    }

    /// The projection as first written: every row copied, every tool call searched for.
    fn plain(rows: &[Row]) -> Vec<Entry> {
        let mut out: Vec<Entry> = Vec::new();
        let absorb = |e: &mut Entry, seq: i64, how: &'static str| {
            e.seq_end = e.seq_end.max(seq);
            match e.ranges.last_mut() {
                Some(last) if seq <= last.1 + 1 => last.1 = last.1.max(seq),
                _ => e.ranges.push((seq, seq)),
            }
            if !e.collapsed.contains(&how) {
                e.collapsed.push(how);
            }
        };
        for entry in canonical(rows) {
            let k = kind(&entry.item).to_string();
            let id = |e: &Entry, key: &str| e.item.get(key).cloned();
            if k == "tool_call" && id(&entry, "callId").is_some() {
                let same = |e: &&mut Entry| {
                    kind(&e.item) == "tool_call" && id(e, "callId") == id(&entry, "callId")
                };
                if let Some(prev) = out.iter_mut().rev().find(same) {
                    prev.item = entry.item;
                    absorb(prev, entry.seq_start, "tool_lifecycle");
                    continue;
                }
            }
            let how = match k.as_str() {
                "assistant_message" => "assistant_merge",
                "reasoning" => "reasoning_merge",
                _ => "",
            };
            if let Some(last) = out.last_mut().filter(|_| !how.is_empty()) {
                let other = how == "assistant_merge"
                    && id(&entry, "messageId").is_some_and(|m| !m.is_null())
                    && id(last, "messageId") != id(&entry, "messageId");
                if kind(&last.item) == k
                    && last.turn_id == entry.turn_id
                    && last.seq_end + 1 == entry.seq_start
                    && !other
                {
                    let text = format!("{}{}", text_of(&last.item), text_of(&entry.item));
                    last.item["text"] = json!(text);
                    absorb(last, entry.seq_start, how);
                    continue;
                }
            }
            out.push(entry);
        }
        out
    }

    #[test]
    fn projecting_in_place_changes_nothing() {
        let mut seed = 7u64;
        let mut roll = move |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) % n
        };
        for _ in 0..300 {
            let mut seq = 0;
            let rows: Vec<Row> = (0..60)
                .map(|_| {
                    seq += 1 + i64::from(roll(12) == 0);
                    let text = format!("t{seq} ");
                    let item = match roll(9) {
                        0 => json!({ "type": "user_message", "text": text }),
                        1 => json!({ "type": "reasoning", "text": text }),
                        2 => {
                            json!({ "type": "assistant_message", "text": text, "messageId": null })
                        }
                        3 => json!({ "type": "assistant_message", "text": text,
                            "messageId": roll(2) }),
                        4 => json!({ "type": "assistant_message" }),
                        5 => json!({ "type": "tool_call", "callId": roll(2), "status": text }),
                        6 => json!({ "type": "tool_call", "status": text }),
                        _ => json!({ "type": "tool_call", "callId": format!("c{}", roll(6)),
                            "status": text }),
                    };
                    let mut row = row(seq, item);
                    row.turn_id = (roll(8) > 0).then(|| format!("turn{}", seq / 20));
                    row.timestamp = text;
                    row
                })
                .collect();
            let same = |a: &[Entry], b: &[Entry]| {
                let json = |e: &[Entry]| e.iter().map(|e| e.to_payload("p")).collect::<Vec<_>>();
                assert_eq!(json(a), json(b));
            };
            let want = plain(&rows);
            same(&projected(&rows), &want);
            let one: Vec<Entry> = tool_call(&rows, "c1").into_iter().collect();
            let is_one = |e: &&Entry| e.item["callId"] == "c1";
            let expected: Vec<Entry> = want.iter().filter(is_one).cloned().collect();
            same(&one, &expected);
        }
    }

    /// A chat of thousands of calls is opened under the lock every agent needs: once 2.5 s.
    #[test]
    fn a_page_of_a_very_long_chat_is_quick() {
        let mut rows = Vec::new();
        for i in 0..40_000 {
            for status in ["running", "completed"] {
                let output = "x".repeat(200);
                rows.push(row(
                    rows.len() as i64 + 1,
                    json!({ "type": "tool_call",
                    "callId": format!("c{i}"), "status": status, "detail": { "output": output } }),
                ));
            }
        }
        let last = rows.len() as i64;
        let started = std::time::Instant::now();
        let page = select_page(&rows, (1, last), "tail", None, 200);
        assert_eq!(page.entries.len(), 200);
        // Searching for each call took minutes; the margin is for a busy machine.
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }
}
