//! Commit messages and PR title/body written by an LLM when the client sends
//! none, ported from `session/checkout/git-metadata-generator.ts` and
//! `utils/build-metadata-prompt.ts`. Runs through the native agent manager
//! (`agents::structured`), so it is only claimed with `FROGG_RS_NATIVE_AGENTS` on;
//! otherwise Node's generator answers as before.
//!
//! The generated text is filled into the request, which then takes the normal
//! native commit / PR-create path.

use super::diff::{self, Compare};
use super::git::{self, checkout_error, Ctx};
use super::Outcome;
use crate::agents::structured::{Schema, StructuredError};
use crate::agents::Hub;
use serde_json::{json, Value};
use std::path::Path;

const COMMIT_MESSAGE_FALLBACK: &str = "Update files";
const PULL_REQUEST_FALLBACK_TITLE: &str = "Update changes";
const MAX_COMMIT_PATCH_CHARS: usize = 120_000;
const MAX_PULL_REQUEST_PATCH_CHARS: usize = 200_000;

const COMMIT_SCHEMA: &str = r#"{
  "$schema": "http://json-schema.org/draft-07/schema#",
  "type": "object",
  "properties": {
    "message": {
      "type": "string",
      "minLength": 1,
      "maxLength": 72,
      "description": "Concise git commit message, imperative mood, no trailing period."
    }
  },
  "required": [
    "message"
  ],
  "title": "CommitMessage"
}"#;

const PULL_REQUEST_SCHEMA: &str = r#"{
  "$schema": "http://json-schema.org/draft-07/schema#",
  "type": "object",
  "properties": {
    "title": {
      "type": "string",
      "minLength": 1,
      "maxLength": 72
    },
    "body": {
      "type": "string",
      "minLength": 1
    }
  },
  "required": [
    "title",
    "body"
  ],
  "title": "PullRequest"
}"#;

fn blank(message: &Value, key: &str) -> bool {
    message
        .get(key)
        .and_then(Value::as_str)
        .map_or(true, |s| s.trim().is_empty())
}

/// A commit or PR create whose text the daemon must write.
pub fn needs_text(message: &Value) -> bool {
    match message.get("type").and_then(Value::as_str) {
        Some("checkout_commit_request") => blank(message, "message"),
        Some("checkout_pr_create_request") => blank(message, "title") || blank(message, "body"),
        _ => false,
    }
}

/// The request as it will look once filled, for the inner `claims` checks.
pub fn with_placeholder(message: &Value) -> Value {
    let mut m = message.clone();
    for key in ["message", "title", "body"] {
        let wanted = match key {
            "message" => m["type"] == "checkout_commit_request",
            _ => m["type"] == "checkout_pr_create_request",
        };
        // A present non-string stays as is so the shape check still rejects it.
        if wanted && m.get(key).map_or(true, |v| v.as_str().is_some()) && blank(&m, key) {
            m[key] = json!("x");
        }
    }
    m
}

/// Fills the missing text. Err is the reply to send (diff or git failure).
/// `focus` is the connection's focused agent, whose model is tried as in TS.
pub async fn fill(
    message: &Value,
    ctx: &Ctx,
    hub: &Hub,
    focus: Option<&str>,
) -> Result<Value, Outcome> {
    let reply_cwd = message["cwd"].as_str().unwrap_or_default().to_string();
    let request_id = message["requestId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let cwd = git::expand_tilde(&reply_cwd);
    let mut filled = message.clone();
    if message["type"] == "checkout_commit_request" {
        match commit_message(&cwd, ctx, hub, focus).await {
            Ok(text) => filled["message"] = json!(text),
            Err(e) => {
                return Err(Outcome::reply(
                    "checkout_commit_response",
                    json!({ "cwd": reply_cwd, "success": false, "error": checkout_error(&e), "requestId": request_id }),
                ))
            }
        }
    } else {
        let base = message.get("baseRef").and_then(Value::as_str);
        match pull_request_text(&cwd, base, ctx, hub, focus).await {
            Ok((title, body)) => {
                if blank(message, "title") {
                    filled["title"] = json!(title);
                }
                if blank(message, "body") {
                    filled["body"] = json!(body);
                }
            }
            Err(e) => {
                return Err(Outcome::reply(
                    "checkout_pr_create_response",
                    json!({ "cwd": reply_cwd, "url": null, "number": null, "error": checkout_error(&e), "requestId": request_id }),
                ))
            }
        }
    }
    Ok(filled)
}

struct PromptSpec {
    compare: Compare,
    max_patch_chars: usize,
    contract: &'static str,
    style_key: &'static str,
    style_default: &'static str,
    json_hint: &'static str,
}

async fn commit_message(
    cwd: &str,
    ctx: &Ctx,
    hub: &Hub,
    focus: Option<&str>,
) -> anyhow::Result<String> {
    let prompt = prompt_for_diff(
        cwd,
        ctx,
        &PromptSpec {
            compare: Compare {
                base: false,
                base_ref: None,
                ignore_whitespace: false,
            },
            max_patch_chars: MAX_COMMIT_PATCH_CHARS,
            contract: "Write a concise git commit message for the changes below.",
            style_key: "commitMessage",
            style_default: "Concise, imperative mood, no trailing period.",
            json_hint: "Return JSON only with a single field 'message'.",
        },
    )
    .await?;
    let schema = Schema {
        json_schema: COMMIT_SCHEMA,
        validate: &validate_commit,
    };
    Ok(
        match hub.generate_structured(cwd, &prompt, &schema, focus).await {
            Ok(v) => v["message"].as_str().unwrap_or_default().to_string(),
            Err(StructuredError::Exhausted(attempts)) => {
                tracing::warn!(
                    ?attempts,
                    "commit message generation failed; using the fallback"
                );
                COMMIT_MESSAGE_FALLBACK.into()
            }
        },
    )
}

async fn pull_request_text(
    cwd: &str,
    base_ref: Option<&str>,
    ctx: &Ctx,
    hub: &Hub,
    focus: Option<&str>,
) -> anyhow::Result<(String, String)> {
    let prompt = prompt_for_diff(
        cwd,
        ctx,
        &PromptSpec {
            compare: Compare {
                base: true,
                base_ref: base_ref
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                    .map(str::to_owned),
                ignore_whitespace: false,
            },
            max_patch_chars: MAX_PULL_REQUEST_PATCH_CHARS,
            contract: "Write a pull request title and body for the changes below.",
            style_key: "pullRequest",
            style_default: "Clear, descriptive title; body explaining what changed and why.",
            json_hint: "Return JSON only with fields 'title' and 'body'.",
        },
    )
    .await?;
    let schema = Schema {
        json_schema: PULL_REQUEST_SCHEMA,
        validate: &validate_pull_request,
    };
    Ok(
        match hub.generate_structured(cwd, &prompt, &schema, focus).await {
            Ok(v) => (
                v["title"].as_str().unwrap_or_default().to_string(),
                v["body"].as_str().unwrap_or_default().to_string(),
            ),
            Err(StructuredError::Exhausted(attempts)) => {
                tracing::warn!(?attempts, "PR text generation failed; using the fallback");
                (
                    PULL_REQUEST_FALLBACK_TITLE.into(),
                    format!("Automated PR generated by {}.", crate::branding::NAME),
                )
            }
        },
    )
}

async fn prompt_for_diff(cwd: &str, ctx: &Ctx, spec: &PromptSpec) -> anyhow::Result<String> {
    let (files, patch) = diff::diff_with_text(cwd, &spec.compare, ctx).await?;
    let patch = truncate_patch(&patch, spec.max_patch_chars);
    let after = [
        spec.json_hint.to_string(),
        String::new(),
        render_file_list(&files),
        String::new(),
        if patch.is_empty() {
            "(No diff available)".to_string()
        } else {
            patch
        },
    ]
    .join("\n");
    let style = style_override(cwd, spec.style_key)
        .await
        .unwrap_or_else(|| spec.style_default.to_string());
    Ok([spec.contract.to_string(), style, after].join("\n\n"))
}

/// `metadataGeneration.<key>.instructions` from the repo's frogg.json.
async fn style_override(cwd: &str, key: &str) -> Option<String> {
    let root = git::read_trimmed(cwd, &["rev-parse", "--show-toplevel"]).await?;
    let text = std::fs::read_to_string(Path::new(&root).join("frogg.json")).ok()?;
    let config: Value = serde_json::from_str(&text).ok()?;
    config
        .pointer(&format!("/metadataGeneration/{key}/instructions"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// `renderFileList`.
pub fn render_file_list(files: &[Value]) -> String {
    if files.is_empty() {
        return "Files changed: (unknown)".into();
    }
    let mut lines = vec!["Files changed:".to_string()];
    for f in files {
        let change = if f["isNew"] == true {
            "A"
        } else if f["isDeleted"] == true {
            "D"
        } else {
            "M"
        };
        let status = match f["status"].as_str() {
            Some(s) if s != "ok" => format!(" [{s}]"),
            _ => String::new(),
        };
        lines.push(format!(
            "{change}\t{}\t(+{} -{}){status}",
            f["path"].as_str().unwrap_or_default(),
            f["additions"].as_u64().unwrap_or(0),
            f["deletions"].as_u64().unwrap_or(0),
        ));
    }
    lines.join("\n")
}

/// `truncatePatch`, counting UTF-16 units like JS `length`.
pub fn truncate_patch(patch: &str, max: usize) -> String {
    if patch.encode_utf16().count() <= max {
        return patch.to_string();
    }
    let mut units = 0;
    let mut end = 0;
    for (i, c) in patch.char_indices() {
        if units + c.len_utf16() > max {
            break;
        }
        units += c.len_utf16();
        end = i + c.len_utf8();
    }
    format!("{}\n\n... (diff truncated to {max} chars)\n", &patch[..end])
}

fn type_name(v: Option<&Value>) -> &'static str {
    match v {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

/// zod's issues for `z.string().min(1)[.max(max)]` at `key`.
fn check_string(obj: &Value, key: &str, max: Option<usize>, errors: &mut Vec<String>) {
    let v = obj.get(key);
    let Some(s) = v.and_then(Value::as_str) else {
        errors.push(format!(
            "{key}: Invalid input: expected string, received {}",
            type_name(v)
        ));
        return;
    };
    let len = s.encode_utf16().count();
    if len < 1 {
        errors.push(format!(
            "{key}: Too small: expected string to have >=1 characters"
        ));
    }
    if let Some(max) = max.filter(|m| len > *m) {
        errors.push(format!(
            "{key}: Too big: expected string to have <={max} characters"
        ));
    }
}

fn check_object(v: &Value) -> Result<(), Vec<String>> {
    if v.is_object() {
        Ok(())
    } else {
        Err(vec![format!(
            "(root): Invalid input: expected object, received {}",
            type_name(Some(v))
        )])
    }
}

fn validate_commit(v: &Value) -> Result<(), Vec<String>> {
    check_object(v)?;
    let mut errors = Vec::new();
    check_string(v, "message", Some(72), &mut errors);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn validate_pull_request(v: &Value) -> Result<(), Vec<String>> {
    check_object(v)?;
    let mut errors = Vec::new();
    check_string(v, "title", Some(72), &mut errors);
    check_string(v, "body", None, &mut errors);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_text_and_placeholders() {
        let commit = json!({"type":"checkout_commit_request","cwd":"/r","requestId":"r"});
        assert!(needs_text(&commit));
        assert_eq!(with_placeholder(&commit)["message"], "x");
        let given = json!({"type":"checkout_commit_request","message":"hi"});
        assert!(!needs_text(&given));
        let bad = json!({"type":"checkout_commit_request","message":5});
        assert_eq!(with_placeholder(&bad)["message"], 5);
        let pr = json!({"type":"checkout_pr_create_request","title":"T","body":" "});
        assert!(needs_text(&pr));
        let filled = with_placeholder(&pr);
        assert_eq!(
            (filled["title"].as_str(), filled["body"].as_str()),
            (Some("T"), Some("x"))
        );
    }

    #[test]
    fn validators_match_zod_messages() {
        assert_eq!(
            validate_pull_request(&json!({"title":"","body":5})),
            Err(vec![
                "title: Too small: expected string to have >=1 characters".to_string(),
                "body: Invalid input: expected string, received number".to_string(),
            ])
        );
        assert_eq!(
            validate_commit(&json!({"message":"x".repeat(80)})),
            Err(vec![
                "message: Too big: expected string to have <=72 characters".to_string()
            ])
        );
        assert_eq!(
            validate_commit(&json!({})),
            Err(vec![
                "message: Invalid input: expected string, received undefined".to_string()
            ])
        );
        assert_eq!(
            validate_commit(&json!([])),
            Err(vec![
                "(root): Invalid input: expected object, received array".to_string()
            ])
        );
        assert_eq!(validate_commit(&json!({"message":"Add a"})), Ok(()));
    }

    #[tokio::test]
    async fn commit_text_comes_from_the_agent_or_the_fallback() {
        use crate::workspaces::testutil::{temp_dir, temp_repo};
        let repo = temp_repo();
        std::fs::write(
            repo.join("c.txt"),
            "respond with exactly: {\"message\":\"Add c\"}\n",
        )
        .unwrap();
        let msg =
            json!({"type":"checkout_commit_request","cwd":repo.to_string_lossy(),"requestId":"r"});
        let ctx = Ctx::for_home(temp_dir());

        // No provider has models and none is configured: the product fallback.
        let home = temp_dir();
        let hub = Hub::load(&home);
        let filled = fill(&msg, &ctx, &hub, None).await.unwrap();
        assert_eq!(filled["message"], "Update files");

        // agents.metadataGeneration picks the mock, which answers from the diff.
        let home = temp_dir();
        std::fs::write(
            home.join("config.json"),
            r#"{"agents":{"metadataGeneration":{"providers":[{"provider":"mock"}]}}}"#,
        )
        .unwrap();
        let hub = Hub::load(&home);
        let filled = fill(&msg, &ctx, &hub, None).await.unwrap();
        assert_eq!(filled["message"], "Add c");

        let pr = json!({"type":"checkout_pr_create_request","cwd":repo.to_string_lossy(),
            "requestId":"r","title":"Keep"});
        let filled = fill(&pr, &ctx, &hub, None).await.unwrap();
        assert_eq!(filled["title"], "Keep");
        // No base to compare against and the mock's reply fails the schema: fallback body.
        assert_eq!(
            filled["body"],
            format!("Automated PR generated by {}.", crate::branding::NAME)
        );
    }

    #[test]
    fn file_list_and_truncation() {
        let files = vec![
            json!({"path":"a","isNew":true,"additions":2,"deletions":0,"status":"ok"}),
            json!({"path":"b","isDeleted":true,"additions":0,"deletions":1,"status":"binary"}),
            json!({"path":"c","additions":1,"deletions":1}),
        ];
        assert_eq!(
            render_file_list(&files),
            "Files changed:\nA\ta\t(+2 -0)\nD\tb\t(+0 -1) [binary]\nM\tc\t(+1 -1)"
        );
        assert_eq!(render_file_list(&[]), "Files changed: (unknown)");
        assert_eq!(truncate_patch("abc", 3), "abc");
        assert_eq!(
            truncate_patch("abcd", 2),
            "ab\n\n... (diff truncated to 2 chars)\n"
        );
    }
}
