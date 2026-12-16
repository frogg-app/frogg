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
            if kind(&last.item) == item_kind && last.turn_id == entry.turn_id {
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
}
