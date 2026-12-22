//! `POST /api/report`: a team bug report from the Frogg client, forwarded by the daemon
//! (`daemon.bug_report.submit`, gated on the daemon's `teamBugReports` config). Posted to the
//! configured channel as an embed with the diagnostics the reporter chose to include.

use serde_json::{json, Value};

use crate::ctx::Ctx;

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("").trim()
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// A fenced block that cannot be closed early by the text inside it.
fn fenced(text: &str, max: usize) -> String {
    format!("```\n{}\n```", clip(&text.replace("```", "ˋˋˋ"), max - 8))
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
    let mut desc = clip(s(r, "description"), 3000);
    let steps = s(r, "steps");
    if !steps.is_empty() {
        if !desc.is_empty() {
            desc.push_str("\n\n");
        }
        desc.push_str("**Steps**\n");
        desc.push_str(&clip(steps, 900));
    }
    // Discord: at most 25 fields, 1024 chars per value, 6000 chars per embed.
    let fields: Vec<Value> = r
        .get("diagnostics")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|d| !s(d, "text").is_empty())
        .take(8)
        .map(|d| {
            json!({
                "name": clip(if s(d, "label").is_empty() { "Info" } else { s(d, "label") }, 60),
                "value": fenced(s(d, "text"), 500),
            })
        })
        .collect();
    let mut footer = format!("Sent from the Frogg app by {}", clip(s(r, "reporter"), 40));
    let dv = s(r, "daemonVersion");
    if !dv.is_empty() {
        footer.push_str(&format!(" · daemon {dv}"));
    }
    Ok(json!({
        "embeds": [{
            "title": clip(&format!("{label}: {title}"), 256),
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
                <= 500
        );
    }
}
