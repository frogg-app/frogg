//! `SortablePager` (`pagination/sortable-pager.ts`, `cursor.ts`): one sorted page of a
//! directory listing, and the opaque cursor that names where the next one starts.

use std::cmp::Ordering;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::{json, Map, Value};

pub struct Pager {
    pub keys: &'static [&'static str],
    /// The key, and whether it ascends.
    pub default_sort: (&'static str, bool),
    /// Names the request in errors.
    pub label: &'static str,
}

pub type Sort = Vec<(String, bool)>;

/// An item's place in a listing: its value for each sort key, then its id.
#[derive(Debug, Clone, PartialEq)]
pub struct Position {
    pub values: Vec<Value>,
    pub id: String,
}

impl Position {
    pub fn new(id: &str, sort: &Sort, value: impl Fn(&str) -> Value) -> Self {
        Self {
            values: sort.iter().map(|(key, _)| value(key)).collect(),
            id: id.to_string(),
        }
    }

    pub fn compare(&self, other: &Self, sort: &Sort) -> Ordering {
        for ((_, asc), (a, b)) in sort.iter().zip(self.values.iter().zip(&other.values)) {
            let base = compare_values(a, b);
            if base != Ordering::Equal {
                return if *asc { base } else { base.reverse() };
            }
        }
        self.id.cmp(&other.id)
    }

    /// The cursor for the page after this item.
    pub fn encode(&self, sort: &Sort) -> String {
        let values: Map<String, Value> = sort
            .iter()
            .zip(&self.values)
            .map(|((key, _), value)| (key.clone(), value.clone()))
            .collect();
        let sort: Vec<Value> = sort
            .iter()
            .map(|(k, asc)| json!({ "key": k, "direction": if *asc { "asc" } else { "desc" } }))
            .collect();
        let text = json!({ "sort": sort, "values": values, "id": self.id }).to_string();
        URL_SAFE_NO_PAD.encode(text)
    }
}

/// `compareValues`.
fn compare_values(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        _ if a == b => Ordering::Equal,
        (Value::Null, _) => Ordering::Less,
        (_, Value::Null) => Ordering::Greater,
        (Value::Number(x), Value::Number(y)) => x
            .as_f64()
            .partial_cmp(&y.as_f64())
            .unwrap_or(Ordering::Equal),
        _ => {
            let s = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
            s(a).cmp(&s(b))
        }
    }
}

impl Pager {
    /// The request's `sort` without repeats, or the default.
    pub fn sort(&self, raw: &Value) -> Sort {
        let mut out = Sort::new();
        for entry in raw.as_array().into_iter().flatten() {
            let Some(key) = entry["key"].as_str() else {
                continue;
            };
            if self.keys.contains(&key) && !out.iter().any(|(k, _)| k == key) {
                out.push((key.to_string(), entry["direction"] == "asc"));
            }
        }
        if out.is_empty() {
            out.push((self.default_sort.0.into(), self.default_sort.1));
        }
        out
    }

    /// Where a request's `page.cursor` left off. Err: not one of ours, or made for
    /// another sort.
    pub fn decode(&self, token: &str, sort: &Sort) -> Result<Position, String> {
        let invalid = || format!("Invalid {} cursor", self.label);
        let bytes = URL_SAFE_NO_PAD
            .decode(token.trim_end_matches('='))
            .map_err(|_| invalid())?;
        let parsed: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        let (Some(raw), Some(id)) = (parsed["sort"].as_array(), parsed["id"].as_str()) else {
            return Err(invalid());
        };
        if !parsed["values"].is_object() {
            return Err(invalid());
        }
        let mut cursor_sort = Sort::new();
        for entry in raw {
            let (Some(key), Some(dir)) = (entry["key"].as_str(), entry["direction"].as_str())
            else {
                return Err(invalid());
            };
            if !self.keys.contains(&key) || !(dir == "asc" || dir == "desc") {
                return Err(invalid());
            }
            cursor_sort.push((key.to_string(), dir == "asc"));
        }
        if cursor_sort != *sort {
            return Err(format!("{} cursor does not match current sort", self.label));
        }
        Ok(Position::new(id, sort, |key| parsed["values"][key].clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursors_round_trip_and_page() {
        let pager = Pager {
            keys: &["name", "at"],
            default_sort: ("at", false),
            label: "fetch_things",
        };
        let sort = pager.sort(&json!([{ "key": "name", "direction": "asc" }]));
        let a = Position::new("a", &sort, |_| json!("alpha"));
        let b = Position::new("b", &sort, |_| json!("beta"));
        assert_eq!(a.compare(&b, &sort), Ordering::Less);
        let token = a.encode(&sort);
        let cursor = pager.decode(&token, &sort).unwrap();
        assert_eq!(cursor, a);
        assert_eq!(b.compare(&cursor, &sort), Ordering::Greater);
        let default = pager.sort(&Value::Null);
        assert_eq!(default, [("at".to_string(), false)]);
        let error = pager.decode(&token, &default).unwrap_err();
        assert_eq!(error, "fetch_things cursor does not match current sort");
        assert!(pager.decode("!!", &sort).is_err());
    }
}
