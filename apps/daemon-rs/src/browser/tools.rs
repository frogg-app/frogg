//! The `browser_*` agent MCP tools (`browser-tools/tools.ts`) over the native broker.
//!
//! `call` returns None, leaving the call to Node, when no browser host is connected to
//! this front or the arguments are not ones this module validates with certainty; Node's
//! zod schemas then produce the validation errors and its broker serves the call.

use serde_json::{json, Map, Value};

use super::{global, DEFAULT_TIMEOUT_MS};

/// The caller as `resolveBrowserToolContext` sees it.
#[derive(Default)]
pub struct Caller {
    pub agent_id: Option<String>,
    pub cwd: Option<String>,
    pub workspace_id: Option<String>,
}

const WORKSPACE_CONTEXT_MESSAGE: &str = "This browser tool needs a workspace. Start the agent from a workspace before calling browser_new_tab or browser_list_tabs.";

/// Answers a `browser_*` tool call, or None to leave it to Node.
/// `standalone`: no Node worker to defer to, so with no host the call fails with
/// `browser_no_host` here rather than leaving it to Node's broker.
pub async fn call(
    name: &str,
    args: &Map<String, Value>,
    caller: Caller,
    standalone: bool,
) -> Option<Value> {
    let broker = global();
    if broker.host_count() == 0 && !standalone {
        return None;
    }
    let a = Args(args);
    let mut timeout_ms = DEFAULT_TIMEOUT_MS;
    let (command, cmd_args): (&str, Value) = match name {
        "browser_list_tabs" => ("list_tabs", json!({})),
        "browser_new_tab" => match a.opt_str("url")? {
            Some(url) => ("new_tab", json!({ "url": input_url(url, standalone)? })),
            None => ("new_tab", json!({})),
        },
        "browser_snapshot" => ("snapshot", json!({ "browserId": a.browser_id()? })),
        "browser_click" => {
            let button = a.opt_str("button")?.unwrap_or("left");
            if !["left", "right", "middle"].contains(&button) {
                return None;
            }
            let modifiers = match args.get("modifiers") {
                None => vec![],
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|m| {
                        m.as_str()
                            .filter(|m| ["Alt", "Control", "Meta", "Shift"].contains(m))
                    })
                    .collect::<Option<Vec<_>>>()?,
                Some(_) => return None,
            };
            (
                "click",
                json!({
                    "browserId": a.browser_id()?,
                    "ref": a.reference("ref")?,
                    "button": button,
                    "doubleClick": a.opt_bool("doubleClick")?.unwrap_or(false),
                    "modifiers": modifiers,
                }),
            )
        }
        "browser_fill" | "browser_select" => (
            if name == "browser_fill" {
                "fill"
            } else {
                "select"
            },
            json!({ "browserId": a.browser_id()?, "ref": a.reference("ref")?, "value": a.str("value")? }),
        ),
        "browser_wait" => {
            let text = a.opt_str("text")?;
            let url = a.opt_str("url")?;
            if text.is_some_and(str::is_empty) || url.is_some_and(str::is_empty) {
                return None;
            }
            if text.is_some() == url.is_some() {
                return None;
            }
            let mut out = json!({ "browserId": a.browser_id()? });
            if let Some(text) = text {
                out["text"] = json!(text);
            }
            if let Some(url) = url {
                out["url"] = json!(url);
            }
            if let Some(ms) = a.opt_positive_int("timeoutMs")? {
                if ms > 30_000 {
                    return None;
                }
                out["timeoutMs"] = json!(ms);
                timeout_ms = ms as u64 + 1_000;
            }
            ("wait", out)
        }
        "browser_type" | "browser_keypress" => {
            let (command, key, field) = if name == "browser_type" {
                ("type", "text", a.str("text")?)
            } else {
                ("keypress", "key", a.str("key").filter(|k| !k.is_empty())?)
            };
            let mut out = json!({ "browserId": a.browser_id()? });
            if let Some(reference) = a.opt_reference("ref")? {
                out["ref"] = json!(reference);
            }
            out[key] = json!(field);
            (command, out)
        }
        "browser_navigate" => (
            "navigate",
            json!({ "browserId": a.browser_id()?, "url": input_url(a.str("url")?, standalone)? }),
        ),
        "browser_back" | "browser_forward" | "browser_reload" | "browser_close_tab" => (
            &name["browser_".len()..],
            json!({ "browserId": a.browser_id()? }),
        ),
        "browser_screenshot" => (
            "screenshot",
            json!({ "browserId": a.browser_id()?, "fullPage": a.opt_bool("fullPage")?.unwrap_or(false) }),
        ),
        "browser_upload" => {
            let paths = match args.get("filePaths") {
                Some(Value::Array(items)) if !items.is_empty() => items
                    .iter()
                    .map(|p| p.as_str().filter(|p| !p.is_empty()))
                    .collect::<Option<Vec<_>>>()?,
                _ => return None,
            };
            (
                "upload",
                json!({ "browserId": a.browser_id()?, "ref": a.reference("ref")?, "filePaths": paths }),
            )
        }
        "browser_hover" => (
            "hover",
            json!({ "browserId": a.browser_id()?, "ref": a.reference("ref")? }),
        ),
        "browser_drag" => (
            "drag",
            json!({
                "browserId": a.browser_id()?,
                "sourceRef": a.reference("sourceRef")?,
                "targetRef": a.reference("targetRef")?,
            }),
        ),
        "browser_logs" => {
            let max = a.opt_positive_int("maxEntries")?.unwrap_or(50);
            if max > 200 {
                return None;
            }
            (
                "logs",
                json!({ "browserId": a.browser_id()?, "maxEntries": max }),
            )
        }
        "browser_evaluate" => {
            let mut out = json!({
                "browserId": a.browser_id()?,
                "function": a.str("function").filter(|f| !f.is_empty())?,
            });
            if let Some(reference) = a.opt_reference("ref")? {
                out["ref"] = json!(reference);
            }
            ("evaluate", out)
        }
        "browser_scroll" => {
            let mut out = json!({ "browserId": a.browser_id()? });
            if let Some(reference) = a.opt_reference("ref")? {
                out["ref"] = json!(reference);
            }
            out["deltaX"] = a.number("deltaX")?;
            out["deltaY"] = a.number("deltaY")?;
            ("scroll", out)
        }
        "browser_resize" => (
            "resize",
            json!({
                "browserId": a.browser_id()?,
                "width": a.opt_positive_int("width")??,
                "height": a.opt_positive_int("height")??,
            }),
        ),
        _ => return None,
    };

    let mut context = Map::new();
    if let Some(id) = &caller.agent_id {
        context.insert("agentId".into(), json!(id));
    }
    if let Some(cwd) = &caller.cwd {
        context.insert("cwd".into(), json!(cwd));
    }
    if let Some(workspace) = &caller.workspace_id {
        context.insert("workspaceId".into(), json!(workspace));
    }
    if matches!(command, "list_tabs" | "new_tab") && caller.workspace_id.is_none() {
        let payload = super::failure(
            "browser-tools-workspace-context",
            "browser_denied",
            WORKSPACE_CONTEXT_MESSAGE,
            false,
        );
        return Some(result(&payload, Value::Object(context)));
    }

    let mut request = json!({
        "type": "browser.automation.execute.request",
        "requestId": format!("browser_{}", uuid::Uuid::new_v4()),
    });
    for (key, value) in &context {
        request[key] = value.clone();
    }
    request["command"] = json!({ "command": command, "args": cmd_args });
    let payload = global().execute(request, timeout_ms).await;
    if let Some(browser_id) = cmd_args.get("browserId") {
        context.insert("browserId".into(), browser_id.clone());
    }
    tracing::debug!(tool = name, "browser tool served natively");
    Some(result(&payload, Value::Object(context)))
}

/// Strict reads of the tool's zod input; None for anything zod might treat differently.
struct Args<'a>(&'a Map<String, Value>);

impl<'a> Args<'a> {
    fn opt_str(&self, key: &str) -> Option<Option<&'a str>> {
        match self.0.get(key) {
            None => Some(None),
            Some(Value::String(s)) => Some(Some(s)),
            Some(_) => None,
        }
    }
    fn str(&self, key: &str) -> Option<&'a str> {
        self.opt_str(key)?
    }
    fn opt_bool(&self, key: &str) -> Option<Option<bool>> {
        match self.0.get(key) {
            None => Some(None),
            Some(Value::Bool(b)) => Some(Some(*b)),
            Some(_) => None,
        }
    }
    fn opt_positive_int(&self, key: &str) -> Option<Option<i64>> {
        match self.0.get(key) {
            None => Some(None),
            Some(v) => v.as_i64().filter(|n| *n > 0).map(Some),
        }
    }
    fn number(&self, key: &str) -> Option<Value> {
        self.0.get(key).filter(|v| v.is_number()).cloned()
    }
    fn browser_id(&self) -> Option<&'a str> {
        self.str("browserId").filter(|id| is_browser_id(id))
    }
    fn reference(&self, key: &str) -> Option<&'a str> {
        self.str(key).filter(|r| is_ref(r))
    }
    fn opt_reference(&self, key: &str) -> Option<Option<&'a str>> {
        match self.opt_str(key)? {
            Some(r) if !is_ref(r) => None,
            other => Some(other),
        }
    }
}

/// `/^@e\d+$/`.
fn is_ref(value: &str) -> bool {
    value
        .strip_prefix("@e")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// `BROWSER_AUTOMATION_BROWSER_ID_PATTERN`: a v4 UUID or `\d{13,}-[0-9a-f]+`.
fn is_browser_id(value: &str) -> bool {
    let hex = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit());
    let parts: Vec<&str> = value.split('-').collect();
    if let [a, b, c, d, e] = parts.as_slice() {
        let variant = d.as_bytes().first().is_some_and(|v| b"89abAB".contains(v));
        if a.len() == 8
            && b.len() == 4
            && c.len() == 4
            && d.len() == 4
            && e.len() == 12
            && parts.iter().all(|p| hex(p))
            && c.starts_with('4')
            && variant
        {
            return true;
        }
    }
    matches!(parts.as_slice(), [stamp, tail]
        if stamp.len() >= 13 && stamp.bytes().all(|b| b.is_ascii_digit()) && hex(tail))
}

/// Whether `value` matches the listed pattern of a browser argument.
pub(crate) fn fits_pattern(name: &str, value: &str) -> bool {
    if name == "browserId" {
        is_browser_id(value)
    } else {
        is_ref(value)
    }
}

/// An http(s) URL, or a bare host for `http://`, that the browser itself can judge.
pub(crate) fn is_http_url(value: &str) -> bool {
    loose_http_url(value).is_some()
}

fn loose_http_url(value: &str) -> Option<String> {
    let value = value.trim();
    let lower = value.to_ascii_lowercase();
    let explicit = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"));
    let host = explicit
        .unwrap_or(&lower)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    if host.is_empty() || host.contains(char::is_whitespace) {
        return None;
    }
    if explicit.is_some() {
        return Some(value.to_string());
    }
    let plain = !value.contains("://") && !value.contains(char::is_whitespace);
    plain.then(|| format!("http://{value}"))
}

/// The URL to open. With no worker to judge the unusual ones, the browser does.
fn input_url(value: &str, standalone: bool) -> Option<String> {
    http_url(value).or_else(|| standalone.then(|| loose_http_url(value)).flatten())
}

/// `BrowserHttpUrlInputSchema` (`normalizeHttpUrlInput`) for the plain cases: an
/// `http(s)://host[...]` URL, or a bare host that becomes `http://host`. Anything the
/// WHATWG parser might judge differently returns None and goes to Node.
fn http_url(value: &str) -> Option<String> {
    let value = value.trim();
    let lower = value.to_ascii_lowercase();
    let (url, rest) = if lower.starts_with("http://") {
        (value.to_string(), &value[7..])
    } else if lower.starts_with("https://") {
        (value.to_string(), &value[8..])
    } else {
        if value.contains("://") {
            return None;
        }
        (format!("http://{value}"), value)
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_ok = !authority.is_empty()
        && authority
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.:".contains(&b))
        && !authority.starts_with([':', '.'])
        && authority.split(':').count() <= 2
        && authority.split_once(':').map_or(true, |(_, port)| {
            !port.is_empty()
                && port.len() <= 5
                && port.bytes().all(|b| b.is_ascii_digit())
                && port.parse::<u32>().is_ok_and(|p| p < 65536)
        });
    let rest_ok = rest.bytes().all(|b| b.is_ascii_graphic());
    (host_ok && rest_ok).then_some(url)
}

/// `browserToolResult`.
fn result(payload: &Value, context: Value) -> Value {
    let dialogs = payload.get("dialogs").filter(|d| !d.is_null());
    if payload["ok"] == json!(true) {
        let result = &payload["result"];
        let mut content =
            vec![json!({ "type": "text", "text": with_dialogs(success_summary(result), dialogs) })];
        let mut structured_result = result.clone();
        if result["command"] == "screenshot" {
            content.push(json!({
                "type": "image",
                "data": result["dataBase64"],
                "mimeType": result["mimeType"],
            }));
            if let Some(map) = structured_result.as_object_mut() {
                map.remove("dataBase64");
            }
        }
        let mut structured = json!({ "ok": true, "result": structured_result });
        if let Some(d) = dialogs {
            structured["dialogs"] = d.clone();
        }
        structured["context"] = context;
        return json!({ "content": content, "structuredContent": structured });
    }
    let error = &payload["error"];
    let mut structured = json!({ "ok": false, "error": error });
    if let Some(d) = dialogs {
        structured["dialogs"] = d.clone();
    }
    structured["context"] = context;
    json!({
        "content": [{ "type": "text", "text": with_dialogs(error_summary(error), dialogs) }],
        "structuredContent": structured,
    })
}

/// `appendDialogSummary`.
fn with_dialogs(summary: String, dialogs: Option<&Value>) -> String {
    let Some(list) = dialogs.and_then(Value::as_array).filter(|l| !l.is_empty()) else {
        return summary;
    };
    let items: Vec<String> = list
        .iter()
        .map(|d| {
            format!(
                "{} {} {}",
                text(&d["action"]),
                text(&d["type"]),
                serde_json::to_string(&d["message"]).unwrap_or_default()
            )
        })
        .collect();
    format!(
        "{summary}\nHandled browser dialog{}: {}.",
        if list.len() == 1 { "" } else { "s" },
        items.join("; ")
    )
}

/// A value as JS template interpolation shows it.
fn text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        other => other.to_string(),
    }
}

fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

/// `summarizeBrowserSuccess` (dialogs appended by the caller).
fn success_summary(r: &Value) -> String {
    let command = r["command"].as_str().unwrap_or("");
    let t = |k: &str| text(&r[k]);
    let has_ref = r["ref"].as_str().is_some_and(|s| !s.is_empty());
    match command {
        "select" => format!("Selected {} in browser element {}.", t("value"), t("ref")),
        "hover" => format!("Hovered browser element {}.", t("ref")),
        "drag" => format!("Dragged browser element {} to {}.", t("sourceRef"), t("targetRef")),
        "scroll" if has_ref => format!("Scrolled browser element {} by {}, {}.", t("ref"), t("deltaX"), t("deltaY")),
        "scroll" => format!("Scrolled browser by {}, {}.", t("deltaX"), t("deltaY")),
        "resize" => format!("Resized browser viewport to {}x{}.", t("width"), t("height")),
        "close_tab" => format!("Closed browser tab {}.", t("browserId")),
        "click" => format!("Clicked browser element {}.", t("ref")),
        "fill" => format!("Filled browser element {}.", t("ref")),
        "evaluate" => {
            let mut lines = vec!["Browser evaluate returned:".to_string(), t("resultJson")];
            if r["truncated"].as_bool() == Some(true) {
                lines.push("Result was truncated.".into());
            }
            lines.join("\n")
        }
        "logs" => {
            let console = r["console"].as_array().map_or(0, Vec::len);
            let network = r["network"].as_array().map_or(0, Vec::len);
            format!(
                "Read {} and {network} network entr{}.",
                plural(console, "console log"),
                if network == 1 { "y" } else { "ies" }
            )
        }
        "type" if has_ref => format!("Typed into browser element {}.", t("ref")),
        "type" => "Typed into the focused browser element.".into(),
        "keypress" if has_ref => format!("Pressed {} on browser element {}.", t("key"), t("ref")),
        "keypress" => format!("Pressed {} in the browser.", t("key")),
        "navigate" => format!("Navigated browser to {}.", t("url")),
        "screenshot" => format!("Captured browser screenshot ({}x{}).", t("width"), t("height")),
        "upload" => format!(
            "Uploaded {} to browser element {}.",
            plural(r["filePaths"].as_array().map_or(0, Vec::len), "file"),
            t("ref")
        ),
        "list_tabs" => {
            let tabs = r["tabs"].as_array().cloned().unwrap_or_default();
            if tabs.is_empty() {
                return "No browser tabs are open. Call browser_new_tab to create one.".into();
            }
            let mut lines = vec![format!(
                "Found {}. Use these browserId values for tab-scoped browser tools.",
                plural(tabs.len(), "browser tab")
            )];
            for tab in &tabs {
                let active = if tab["isActive"].as_bool() == Some(true) { " active" } else { "" };
                let title = tab["title"].as_str().filter(|s| !s.is_empty()).unwrap_or("Untitled");
                lines.push(format!(
                    "- browserId={}{active} title={} url={}",
                    text(&tab["browserId"]),
                    serde_json::to_string(title).unwrap_or_default(),
                    text(&tab["url"])
                ));
            }
            lines.join("\n")
        }
        "new_tab" => format!(
            "Created browser tab browserId={} url={}. Use this browserId for tab-scoped browser tools.",
            t("browserId"),
            t("url")
        ),
        "snapshot" => {
            let stats = &r["stats"];
            let nodes = stats["nodeCount"].as_u64().unwrap_or(0) as usize;
            let refs = stats["refCount"].as_u64().unwrap_or(0) as usize;
            let title = r["title"].as_str().filter(|s| !s.is_empty()).unwrap_or("Untitled");
            [
                format!("Snapshot captured {} with {}.", plural(nodes, "node"), plural(refs, "ref")),
                format!("Title: {title}"),
                format!("URL: {}", t("url")),
                String::new(),
                t("snapshot"),
            ]
            .join("\n")
        }
        "wait" => format!("Browser wait matched {}.", t("matched")),
        other => format!("Browser {other} complete."),
    }
}

/// `summarizeBrowserError`.
fn error_summary(error: &Value) -> String {
    match error["code"].as_str() {
        Some("browser_disabled") => {
            "Browser tools are disabled. Enable browser tools on the host, then try again.".into()
        }
        Some("browser_timeout") => {
            "The browser did not respond before the timeout. Try again or check the browser host."
                .into()
        }
        Some("browser_stale_ref") => {
            "That browser element reference is stale. Take a new browser snapshot and try again."
                .into()
        }
        _ => text(&error["message"]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_like_the_zod_schemas() {
        assert!(is_ref("@e12"));
        assert!(!is_ref("@e") && !is_ref("e1"));
        assert!(is_browser_id("11111111-1111-4111-8111-111111111111"));
        assert!(is_browser_id("1700000000000-abc"));
        assert!(!is_browser_id("tab-1") && !is_browser_id("11111111-1111-1111-8111-111111111111"));
        assert_eq!(
            http_url(" example.com/a ").as_deref(),
            Some("http://example.com/a")
        );
        assert_eq!(http_url("HTTPS://x.dev").as_deref(), Some("HTTPS://x.dev"));
        assert_eq!(http_url("ftp://x"), None);
        assert_eq!(http_url("a b"), None);
        assert_eq!(http_url("http://[::1]:80/a b"), None);
        assert!(is_http_url("http://[::1]:80/a b"));
        assert!(!is_http_url("ftp://x") && !is_http_url("a b") && !is_http_url(" "));
    }

    #[test]
    fn summaries_match_node() {
        let payload = json!({ "requestId": "r", "ok": true, "result": {
            "command": "list_tabs",
            "tabs": [{ "browserId": "b", "isActive": true, "title": "", "url": "http://x" }],
        }, "dialogs": [{ "action": "accepted", "type": "alert", "message": "hi" }] });
        let out = result(&payload, json!({}));
        assert_eq!(
            out["content"][0]["text"],
            "Found 1 browser tab. Use these browserId values for tab-scoped browser tools.\n- browserId=b active title=\"Untitled\" url=http://x\nHandled browser dialog: accepted alert \"hi\"."
        );
        let shot = json!({ "requestId": "r", "ok": true, "result": {
            "command": "screenshot", "browserId": "b", "mimeType": "image/png", "dataBase64": "AA==", "width": 2, "height": 3,
        }});
        let out = result(&shot, json!({ "browserId": "b" }));
        assert_eq!(
            out["content"][1],
            json!({ "type": "image", "data": "AA==", "mimeType": "image/png" })
        );
        assert!(out["structuredContent"]["result"]
            .get("dataBase64")
            .is_none());
    }
}
