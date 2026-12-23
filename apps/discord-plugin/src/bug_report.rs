//! `POST /api/report`: a team bug report from the Frogg client, forwarded by the daemon
//! (`daemon.bug_report.submit`, when the daemon's `bugReports` config picks `discord`). Posted to the
//! configured channel as an embed with the diagnostics the reporter chose to include.

use serde_json::{json, Value};

use crate::ctx::Ctx;

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("").trim()
}

/// Discord measures text in UTF-16 code units.
fn units(s: &str) -> usize {
    s.encode_utf16().count()
}

/// At most `max` UTF-16 units, with an ellipsis when cut.
fn clip(s: &str, max: usize) -> String {
    if units(s) <= max {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut n = 0;
    for c in s.chars() {
        if n + c.len_utf16() > max.saturating_sub(1) {
            break;
        }
        n += c.len_utf16();
        out.push(c);
    }
    out.push('…');
    out
}

/// Discord's cap on all of an embed's text: title, description, field names and values, footer.
const EMBED_TOTAL: usize = 6000;

/// A fenced block that cannot be closed early by the text inside it.
fn fenced(text: &str, max: usize) -> String {
    format!(
        "```\n{}\n```",
        clip(&text.replace("```", "ˋˋˋ"), max.saturating_sub(8))
    )
}

/// The Discord message body for a report.
pub fn message(r: &Value) -> Result<Value, String> {
    let title = s(r, "title");
    if title.is_empty() {
        return Err("title is required".into());
    }
    let (label, color) = match s(r, "kind") {
        "feature" => ("Feature request", 0x5865f2),
        "performance" => ("Performance issue", 0xfaa61a),
        _ => ("Bug report", 0xed4245),
    };
    let mut desc = clip(s(r, "description"), 2600);
    let steps = s(r, "steps");
    if !steps.is_empty() {
        if !desc.is_empty() {
            desc.push_str("\n\n");
        }
        desc.push_str("**Steps**\n");
        desc.push_str(&clip(steps, 1200));
    }
    let mut footer = format!("Sent from the app by {}", clip(s(r, "reporter"), 40));
    let dv = s(r, "daemonVersion");
    if !dv.is_empty() {
        footer.push_str(&format!(" · daemon {}", clip(dv, 40)));
    }
    let title = clip(&format!("{label}: {title}"), 256);
    // The user's own words come first; diagnostics share what is left of the total budget.
    let mut budget = EMBED_TOTAL - 50 - units(&title) - units(&desc) - units(&footer);
    // Discord: at most 25 fields, 1024 units per value.
    let mut fields: Vec<Value> = Vec::new();
    for d in r
        .get("diagnostics")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|d| !s(d, "text").is_empty())
        .take(8)
    {
        let name = clip(
            if s(d, "label").is_empty() {
                "Info"
            } else {
                s(d, "label")
            },
            60,
        );
        let room = budget.saturating_sub(units(&name)).min(560);
        if room < 60 {
            break;
        }
        let value = fenced(s(d, "text"), room);
        budget -= units(&name) + units(&value);
        fields.push(json!({ "name": name, "value": value }));
    }
    Ok(json!({
        "embeds": [{
            "title": title,
            "description": desc,
            "color": color,
            "fields": fields,
            "footer": { "text": footer },
        }],
        "allowed_mentions": { "parse": [] },
    }))
}

/// Posts the report; answers the message's link.
pub async fn post(ctx: &Ctx, r: &Value) -> Result<Value, String> {
    let body = message(r)?;
    let channel = ctx.channel()?;
    let m = ctx
        .discord
        .post(&format!("/channels/{channel}/messages"), &body)
        .await?;
    let guild = ctx
        .discord
        .get(&format!("/channels/{channel}"))
        .await
        .ok()
        .and_then(|c| c.get("guild_id").and_then(Value::as_str).map(str::to_owned));
    let url = match (guild, m.get("id").and_then(Value::as_str)) {
        (Some(g), Some(id)) => Some(format!("https://discord.com/channels/{g}/{channel}/{id}")),
        _ => None,
    };
    Ok(json!({ "ok": true, "url": url }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_an_embed() {
        assert!(message(&json!({ "title": "" })).is_err());
        let m = message(&json!({
            "kind": "performance", "title": "Slow", "description": "lag", "steps": "1. open",
            "reporter": "dev1", "daemonVersion": "1.8.0",
            "diagnostics": [
                { "label": "Versions", "text": "app 1.8.0 ```x```" },
                { "label": "Empty", "text": "" },
            ],
        }))
        .unwrap();
        let e = &m["embeds"][0];
        assert_eq!(e["title"], "Performance issue: Slow");
        assert!(e["description"]
            .as_str()
            .unwrap()
            .contains("**Steps**\n1. open"));
        assert_eq!(e["fields"].as_array().unwrap().len(), 1);
        assert!(!e["fields"][0]["value"].as_str().unwrap()[3..]
            .trim_end_matches("```")
            .contains("```"));
        assert!(e["footer"]["text"]
            .as_str()
            .unwrap()
            .contains("dev1 · daemon 1.8.0"));
        assert_eq!(m["allowed_mentions"]["parse"], json!([]));
    }

    fn embed_units(m: &Value) -> usize {
        let e = &m["embeds"][0];
        let mut n = units(e["title"].as_str().unwrap())
            + units(e["description"].as_str().unwrap())
            + units(e["footer"]["text"].as_str().unwrap());
        for f in e["fields"].as_array().unwrap() {
            n += units(f["name"].as_str().unwrap()) + units(f["value"].as_str().unwrap());
        }
        n
    }

    #[test]
    fn every_part_at_max_stays_under_the_embed_total() {
        for unit in ["x", "😀"] {
            let big = |n: usize| unit.repeat(n);
            let diags: Vec<Value> = (0..12)
                .map(|_| json!({ "label": big(200), "text": big(5000) }))
                .collect();
            let m = message(&json!({
                "kind": "bug", "title": big(500), "description": big(5000), "steps": big(5000),
                "reporter": big(200), "daemonVersion": big(200), "diagnostics": diags,
            }))
            .unwrap();
            let total = embed_units(&m);
            assert!(total <= EMBED_TOTAL, "{unit}: {total}");
            let e = &m["embeds"][0];
            assert!(units(e["title"].as_str().unwrap()) <= 256);
            assert!(units(e["description"].as_str().unwrap()) <= 4096);
            assert!(!e["fields"].as_array().unwrap().is_empty());
            for f in e["fields"].as_array().unwrap() {
                assert!(units(f["name"].as_str().unwrap()) <= 256);
                assert!(units(f["value"].as_str().unwrap()) <= 1024);
            }
        }
    }

    #[test]
    fn clips_long_text() {
        let m = message(&json!({ "title": "t", "description": "x".repeat(5000),
            "diagnostics": [{ "label": "Logs", "text": "y".repeat(5000) }] }))
        .unwrap();
        assert!(
            m["embeds"][0]["description"]
                .as_str()
                .unwrap()
                .chars()
                .count()
                <= 3000
        );
        assert!(
            m["embeds"][0]["fields"][0]["value"]
                .as_str()
                .unwrap()
                .chars()
                .count()
                <= 560
        );
    }
}
