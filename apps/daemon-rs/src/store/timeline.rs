//! Timeline windowing, a port of `InMemoryAgentTimelineStore.fetch` from
//! `agent/agent-timeline-store.ts`. Node keeps timelines in memory only, so this
//! is the projection logic the native timeline RPC will run once Rust owns the
//! rows; golden fixtures in `tests/fixtures/store/timeline` pin it to TS.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DEFAULT_FETCH_LIMIT: usize = 200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub seq: i64,
    pub timestamp: String,
    pub item: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_message_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Tail,
    Before,
    After,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cursor {
    pub epoch: String,
    pub seq: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FetchOptions {
    #[serde(default)]
    pub direction: Option<Direction>,
    #[serde(default)]
    pub cursor: Option<Cursor>,
    /// `undefined` is the default limit, 0 is everything; fractions floor.
    #[serde(default)]
    pub limit: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub min_seq: i64,
    pub max_seq: i64,
    pub next_seq: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchResult {
    pub epoch: String,
    pub direction: Direction,
    pub reset: bool,
    pub stale_cursor: bool,
    pub gap: bool,
    pub window: Window,
    pub has_older: bool,
    pub has_newer: bool,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Timeline {
    pub epoch: String,
    pub rows: Vec<Row>,
    pub next_seq: i64,
}

fn last(rows: &[Row], limit: usize, all: bool) -> &[Row] {
    if all || limit >= rows.len() {
        rows
    } else {
        &rows[rows.len() - limit..]
    }
}

impl Timeline {
    pub fn fetch(&self, options: &FetchOptions) -> FetchResult {
        let direction = options.direction.unwrap_or(Direction::Tail);
        let limit = match options.limit {
            None => DEFAULT_FETCH_LIMIT,
            Some(l) => l.floor().max(0.0) as usize,
        };
        let all = limit == 0;
        let rows = &self.rows;
        let min_seq = rows.first().map_or(0, |r| r.seq);
        let max_seq = rows.last().map_or(0, |r| r.seq);
        let window = Window {
            min_seq,
            max_seq,
            next_seq: self.next_seq,
        };
        let result =
            |reset, stale_cursor, gap, has_older, has_newer, selected: &[Row]| FetchResult {
                epoch: self.epoch.clone(),
                direction,
                reset,
                stale_cursor,
                gap,
                window: window.clone(),
                has_older,
                has_newer,
                rows: selected.to_vec(),
            };
        let older = |selected: &[Row]| selected.first().is_some_and(|r| r.seq > min_seq);
        let cursor = options.cursor.as_ref();

        let reset = |stale: bool, gap: bool| {
            let selected = last(rows, limit, all);
            result(true, stale, gap, older(selected), false, selected)
        };
        if cursor.is_some_and(|c| c.epoch != self.epoch) {
            return reset(true, false);
        }
        if direction == Direction::After
            && !rows.is_empty()
            && cursor.is_some_and(|c| c.seq < min_seq - 1)
        {
            return reset(false, true);
        }
        if rows.is_empty() {
            return result(false, false, false, false, false, &[]);
        }

        match direction {
            Direction::Tail => {
                let selected = last(rows, limit, all);
                result(false, false, false, older(selected), false, selected)
            }
            Direction::After => {
                let base = cursor.map_or(0, |c| c.seq);
                let Some(start) = rows.iter().position(|r| r.seq > base) else {
                    return result(false, false, false, base >= min_seq, false, &[]);
                };
                let end = if all {
                    rows.len()
                } else {
                    (start + limit).min(rows.len())
                };
                let selected = &rows[start..end];
                let has_newer = selected.last().is_some_and(|r| r.seq < max_seq);
                // TS reads `selected[0].seq` unguarded; an empty slice only happens
                // with limit 0, which selects all, so `older` is equivalent.
                result(false, false, false, older(selected), has_newer, selected)
            }
            Direction::Before => {
                let before = cursor.map_or(self.next_seq, |c| c.seq);
                let end = rows.iter().position(|r| r.seq >= before);
                let bounded = &rows[..end.unwrap_or(rows.len())];
                let selected = last(bounded, limit, all);
                result(
                    false,
                    false,
                    false,
                    older(selected),
                    end.is_some(),
                    selected,
                )
            }
        }
    }
}
