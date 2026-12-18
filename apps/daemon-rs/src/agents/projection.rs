//! Timeline entries for `fetch_agent_timeline_response`: the canonical rows and
//! the projected view that merges streamed text chunks, after
//! `projectTimelineRows` in `agent/timeline-projection.ts` (assistant and
//! reasoning merges; tool-call lifecycle collapse by `callId`).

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

pub fn projected(rows: &[Row]) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for entry in canonical(rows) {
        let item_kind = kind(&entry.item).to_string();
        // Tool calls: a later row for the same callId replaces the earlier one.
        if item_kind == "tool_call" {
            let call = entry.item.get("callId").cloned();
            if let Some(prev) = out.iter_mut().rev().find(|e| {
                kind(&e.item) == "tool_call"
                    && call.is_some()
                    && e.item.get("callId") == call.as_ref()
            }) {
                prev.item = entry.item;
                prev.absorb(entry.seq_start, "tool_lifecycle");
                continue;
            }
        }
        let merge_kind = match item_kind.as_str() {
            "assistant_message" => Some("assistant_merge"),
            "reasoning" => Some("reasoning_merge"),
            _ => None,
        };
        if let (Some(merge), Some(last)) = (merge_kind, out.last_mut()) {
            // `mergeAssistantChunks`: adjacent rows of one turn, and for
            // assistant text one message (a later chunk without an id joins).
            let other_message = merge == "assistant_merge"
                && entry.item.get("messageId").is_some_and(|m| !m.is_null())
                && last.item.get("messageId") != entry.item.get("messageId");
            if kind(&last.item) == item_kind
                && last.turn_id == entry.turn_id
                && last.seq_end + 1 == entry.seq_start
                && !other_message
            {
                let text = entry.item.get("text").and_then(Value::as_str).unwrap_or("");
                let joined = format!(
                    "{}{}",
                    last.item.get("text").and_then(Value::as_str).unwrap_or(""),
                    text
                );
                last.item["text"] = json!(joined);
                last.absorb(entry.seq_start, merge);
                continue;
            }
        }
        out.push(entry);
    }
    out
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
    projected(rows).len() < limit
}

fn bounds_of(entries: &[Entry]) -> (i64, i64) {
    entries.iter().fold((i64::MAX, i64::MIN), |(lo, hi), e| {
        (lo.min(e.seq_start), hi.max(e.seq_end))
    })
}

fn first_source_seq_in(entry: &Entry, start: i64, end: i64) -> Option<i64> {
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
    let all = projected(rows);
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
                all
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
            let mut eligible: Vec<Entry> = all.into_iter().filter(|e| e.seq_start <= end).collect();
            let total = eligible.len();
            if limit > 0 && limit < total {
                eligible.drain(..total - limit);
            }
            Page {
                start_seq: eligible.first().map(|e| e.seq_start),
                end_seq: Some(end),
                has_older: eligible.len() < total,
                has_newer: end < max_seq,
                entries: eligible,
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
            let (mut lo, mut hi) = bounds_of(take);
            let mut count = take.len();
            let mut selected: Vec<Entry>;
            loop {
                selected = all
                    .iter()
                    .filter(|e| e.seq_start <= hi && e.seq_end >= lo)
                    .cloned()
                    .collect();
                let (nlo, nhi) = bounds_of(&selected);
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
                entries: selected,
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
}
