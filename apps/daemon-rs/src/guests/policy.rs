//! What a guest's request may ask of a model: the rules of the gateway, one adapter per API
//! shape. Every body is parsed, checked against a list of known fields and written out again, so
//! the provider sees exactly what was checked. A field that is not listed is refused, as it could
//! raise the effort or the bill.
//!
//! Field names were checked on 2026-12-31 against each API's reference and against what Claude
//! Code 2.1.358, Codex 0.180.0 and agy really send.

use serde_json::{json, Map, Value};

use super::models::{canonical, takes_effort, Api, Effort};

#[derive(Debug, Clone, PartialEq)]
pub struct Rules {
    pub api: Api,
    /// Canonical model names.
    pub models: Vec<String>,
    /// None when no model of the grant has levels: a request may then not name one.
    pub max_effort: Option<Effort>,
    /// The API's own service, not a compatible server.
    pub official: bool,
    /// A server the owner runs: it may not know the effort field, so none is added.
    pub local: bool,
    /// There is a spending limit: what a request costs has to follow from its size.
    pub limited: bool,
}

/// A checked request.
#[derive(Debug, PartialEq)]
pub struct Checked {
    /// Path and query on the provider's side, after the base URL.
    pub path: String,
    pub body: Value,
    pub model: String,
    pub stream: bool,
    /// Token counts cost nothing.
    pub billable: bool,
    /// The output tokens asked for, when the request says.
    pub max_output: Option<u64>,
    /// Input tokens its pictures and documents can make, apart from its size.
    pub media_tokens: u64,
    /// It writes to the long-lived cache, at the dearer rate.
    pub long_cache: bool,
    /// `anthropic-beta`, only what is known to be harmless.
    pub beta: Option<String>,
}

type Res<T> = Result<T, String>;

const ANTHROPIC_FIELDS: &[&str] = &[
    "cache_control",
    "context_management",
    "diagnostics",
    "inference_geo",
    "max_tokens",
    "messages",
    "metadata",
    "model",
    "output_config",
    "output_format",
    "service_tier",
    "speed",
    "stop_sequences",
    "stream",
    "system",
    "temperature",
    "thinking",
    "tool_choice",
    "tools",
    "top_k",
    "top_p",
];

/// Betas that change neither the model, the price nor the effort. Others are dropped, and the
/// API then refuses the fields that need them.
const ANTHROPIC_BETAS: &[&str] = &[
    "claude-code-",
    "interleaved-thinking-",
    "context-management-",
    "per-turn-control-",
    "mid-conversation-",
    "thinking-token-count-",
    "thinking-display-",
    "thinking-binding-controls-",
    "advanced-tool-use-",
    "tool-search-tool-",
    "effort-",
    "structured-outputs-",
    "compact-",
    "context-1m-",
    "model-context-window-exceeded-",
    "fine-grained-tool-streaming-",
    "token-counting-",
    "prompt-caching-",
    "extended-cache-ttl-",
    "web-search-",
    "task-budgets-",
];

const RESPONSES_FIELDS: &[&str] = &[
    "client_metadata",
    "context_management",
    "include",
    "input",
    "instructions",
    "max_output_tokens",
    "max_tool_calls",
    "metadata",
    "model",
    "parallel_tool_calls",
    "prompt_cache_key",
    "prompt_cache_options",
    "prompt_cache_retention",
    "reasoning",
    "safety_identifier",
    "service_tier",
    "store",
    "stream",
    "stream_options",
    "temperature",
    "text",
    "tool_choice",
    "tools",
    "top_logprobs",
    "top_p",
    "truncation",
    "user",
];

const RESPONSES_ITEMS: &[&str] = &[
    "additional_tools",
    "apply_patch_call",
    "apply_patch_call_output",
    "compaction",
    "compaction_trigger",
    "configuration_update",
    "custom_tool_call",
    "custom_tool_call_output",
    "function_call",
    "function_call_output",
    "local_shell_call",
    "local_shell_call_output",
    "message",
    "reasoning",
    "tool_search_call",
    "tool_search_output",
    "web_search_call",
];

const CHAT_FIELDS: &[&str] = &[
    "frequency_penalty",
    "function_call",
    "functions",
    "logit_bias",
    "logprobs",
    "max_completion_tokens",
    "max_tokens",
    "messages",
    "metadata",
    "modalities",
    "model",
    "n",
    "parallel_tool_calls",
    "prediction",
    "presence_penalty",
    "prompt_cache_key",
    "prompt_cache_options",
    "prompt_cache_retention",
    "reasoning",
    "reasoning_effort",
    "response_format",
    "safety_identifier",
    "seed",
    "service_tier",
    "stop",
    "store",
    "stream",
    "stream_options",
    "temperature",
    "tool_choice",
    "tools",
    "top_logprobs",
    "top_p",
    "user",
    "verbosity",
];

const GEMINI_FIELDS: &[&str] = &[
    "contents",
    "generationConfig",
    "safetySettings",
    "systemInstruction",
    "toolConfig",
    "tools",
];

const GEMINI_CONFIG_FIELDS: &[&str] = &[
    "candidateCount",
    "frequencyPenalty",
    "maxOutputTokens",
    "mediaResolution",
    "presencePenalty",
    "responseJsonSchema",
    "responseMimeType",
    "responseModalities",
    "responseSchema",
    "seed",
    "stopSequences",
    "temperature",
    "thinkingConfig",
    "topK",
    "topP",
];

/// Checks one request. `path` is what follows the provider's part of the gateway URL.
pub fn check(
    rules: &Rules,
    method: &str,
    path: &str,
    query: Option<&str>,
    beta: Option<&str>,
    body: &[u8],
) -> Res<Checked> {
    if method != "POST" {
        return Err(format!("{method} is not allowed here"));
    }
    let route = Route::of(rules, path, query)?;
    let Ok(Value::Object(mut body)) = serde_json::from_slice::<Value>(body) else {
        return Err("The request body is not a JSON object".into());
    };
    let model = match &route.model {
        Some(model) => model.clone(),
        None => body
            .get("model")
            .and_then(Value::as_str)
            .ok_or("The request names no model")?
            .to_string(),
    };
    let model = canonical(&model);
    if !rules.models.contains(&model) {
        return Err(format!(
            "The model \"{}\" is not allowed for this guest",
            clip(&model)
        ));
    }
    let max_output = match rules.api {
        Api::Anthropic => anthropic(rules, &model, &mut body, route.billable)?,
        Api::Responses => responses(rules, &model, &mut body)?,
        Api::Chat => chat(rules, &model, &mut body)?,
        Api::Gemini => gemini(rules, &model, &mut body, route.billable)?,
    };
    let mut media_tokens = 0;
    for part in ["system", "messages", "input", "contents"] {
        if let Some(content) = body.get(part) {
            media_tokens += media(content, rules.limited)?;
        }
    }
    let long_cache = rules.api == Api::Anthropic && has_long_cache(&body);
    let stream = route.stream || body.get("stream") == Some(&Value::Bool(true));
    Ok(Checked {
        path: route.upstream,
        body: Value::Object(body),
        model,
        stream,
        billable: route.billable,
        max_output,
        media_tokens,
        long_cache,
        beta: beta.filter(|_| rules.api == Api::Anthropic).and_then(betas),
    })
}

/// The most tokens a picture makes on any of the APIs, rounded up.
const PICTURE: u64 = 6_000;
/// A document, a recording or a film can fill the whole context window from a few bytes.
const DOCUMENT: u64 = 1_000_000;

/// Counts what `content` holds besides text. With a spending limit, anything the provider would
/// fetch or look up is refused: nobody here knows its size.
fn media(content: &Value, limited: bool) -> Res<u64> {
    let elsewhere = || {
        Err("With a spending limit, pictures and files have to be sent along, not linked to".into())
    };
    match content {
        Value::Array(items) => items.iter().map(|item| media(item, limited)).sum(),
        Value::Object(item) => {
            let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
            let picture = match item.get("image_url") {
                Some(Value::String(url)) => Some(url.as_str()),
                Some(image) => image["url"].as_str(),
                None => None,
            };
            let named = ["file_id", "file_url", "fileData"];
            // Gemini reads both spellings; OpenAI's `file_data` is the file itself.
            let google = item.get("file_data").is_some_and(Value::is_object);
            let linked = kind == "url"
                || google
                || named.iter().any(|k| present(item, k).is_some())
                || picture.is_some_and(|url| !url.starts_with("data:"));
            if linked && limited {
                return elsewhere();
            }
            let inline = item
                .get("inlineData")
                .or_else(|| item.get("inline_data"))
                .map(|d| {
                    d["mimeType"]
                        .as_str()
                        .or(d["mime_type"].as_str())
                        .unwrap_or("")
                });
            let own = match kind {
                "image" | "input_image" | "image_url" | "computer_screenshot" => PICTURE,
                "document" | "input_file" | "file" | "input_audio" | "audio" | "video" => DOCUMENT,
                _ => match inline {
                    Some(mime) if mime.starts_with("image/") => PICTURE,
                    Some(_) => DOCUMENT,
                    None => 0,
                },
            };
            let mut sum = own;
            for (key, value) in item {
                // What a tool was called with, or answered as data, is text to the model.
                let data = ["input", "args", "response", "input_schema", "parameters"];
                if !data.contains(&key.as_str()) {
                    sum += media(value, limited)?;
                }
            }
            Ok(sum)
        }
        _ => Ok(0),
    }
}

fn has_long_cache(body: &Map<String, Value>) -> bool {
    fn any(value: &Value) -> bool {
        match value {
            Value::Array(items) => items.iter().any(any),
            Value::Object(item) => {
                item.get("cache_control").is_some_and(|c| c["ttl"] == "1h")
                    || item.values().any(any)
            }
            _ => false,
        }
    }
    body.get("cache_control").is_some_and(|c| c["ttl"] == "1h") || body.values().any(any)
}

struct Route {
    upstream: String,
    model: Option<String>,
    stream: bool,
    billable: bool,
}

impl Route {
    fn of(rules: &Rules, path: &str, query: Option<&str>) -> Res<Self> {
        let refused = || Err("This address is not available to guests".to_string());
        let route = |upstream: &str, billable| {
            Ok(Route {
                upstream: upstream.into(),
                model: None,
                stream: false,
                billable,
            })
        };
        match (rules.api, path) {
            (Api::Anthropic, "/v1/messages") => route("/v1/messages?beta=true", true),
            (Api::Anthropic, "/v1/messages/count_tokens") => {
                route("/v1/messages/count_tokens?beta=true", false)
            }
            (Api::Responses, "/v1/responses") => route("/v1/responses", true),
            (Api::Chat, "/v1/chat/completions") => route("/v1/chat/completions", true),
            (Api::Gemini, path) => {
                let Some((model, verb)) = path
                    .strip_prefix("/v1beta/models/")
                    .and_then(|rest| rest.split_once(':'))
                else {
                    return refused();
                };
                let plain = |c: char| c.is_ascii_alphanumeric() || "-._".contains(c);
                if model.is_empty() || !model.chars().all(plain) {
                    return refused();
                }
                let (stream, billable) = match verb {
                    "generateContent" => (false, true),
                    "streamGenerateContent" => (true, true),
                    "countTokens" => (false, false),
                    _ => return refused(),
                };
                let sse = query.is_some_and(|q| q.split('&').any(|p| p == "alt=sse"));
                if stream && !sse {
                    return Err("Streamed answers need alt=sse".into());
                }
                Ok(Route {
                    upstream: format!("{path}{}", if stream { "?alt=sse" } else { "" }),
                    model: Some(model.to_string()),
                    stream,
                    billable,
                })
            }
            _ => refused(),
        }
    }
}

fn clip(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(80).collect()
}

fn known(body: &Map<String, Value>, fields: &[&str], what: &str) -> Res<()> {
    match body.keys().find(|k| !fields.contains(&k.as_str())) {
        Some(key) => Err(format!(
            "{what} \"{}\" is not allowed for guests",
            clip(key)
        )),
        None => Ok(()),
    }
}

fn effort(rules: &Rules, value: &Value) -> Res<()> {
    let Some(level) = value.as_str().and_then(Effort::parse) else {
        return Err("The effort level is not one this gateway knows".into());
    };
    match rules.max_effort {
        Some(max) if level <= max => Ok(()),
        Some(max) => Err(format!(
            "Effort \"{}\" is above this guest's highest level, \"{}\"",
            level.as_str(),
            max.as_str()
        )),
        None => Err("This guest may not set an effort level".into()),
    }
}

/// The most thinking tokens a request may ask for.
fn most_thinking(rules: &Rules) -> u64 {
    rules.max_effort.unwrap_or(Effort::High).budget()
}

/// The level to state in a request that names none, when the provider's own default could be
/// above the highest allowed: a default can be as high as `high`.
fn state_effort(rules: &Rules, model: &str) -> Option<Effort> {
    let max = rules.max_effort.filter(|max| *max < Effort::High)?;
    takes_effort(rules.api, model)
        .unwrap_or(!rules.local)
        .then_some(max)
}

fn present<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    map.get(key).filter(|v| !v.is_null())
}

fn one_of(body: &Map<String, Value>, key: &str, allowed: &[&str]) -> Res<()> {
    match present(body, key) {
        Some(v) if !v.as_str().is_some_and(|v| allowed.contains(&v)) => {
            Err(format!("This \"{key}\" is not allowed for guests"))
        }
        _ => Ok(()),
    }
}

fn object<'a>(value: &'a Value, what: &str) -> Res<&'a Map<String, Value>> {
    value
        .as_object()
        .ok_or_else(|| format!("\"{what}\" is not an object"))
}

fn list<'a>(value: Option<&'a Value>, what: &str) -> Res<&'a [Value]> {
    match value {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(_) => Err(format!("\"{what}\" is not a list")),
    }
}

fn tokens(body: &Map<String, Value>, key: &str) -> Res<Option<u64>> {
    match present(body, key) {
        None => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("\"{key}\" is not a whole number")),
    }
}

fn betas(header: &str) -> Option<String> {
    let kept: Vec<&str> = header
        .split(',')
        .map(str::trim)
        .filter(|b| ANTHROPIC_BETAS.iter().any(|known| b.starts_with(known)))
        .filter(|b| b.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
        .collect();
    (!kept.is_empty()).then(|| kept.join(","))
}

fn anthropic(
    rules: &Rules,
    model: &str,
    body: &mut Map<String, Value>,
    billable: bool,
) -> Res<Option<u64>> {
    known(body, ANTHROPIC_FIELDS, "The field")?;
    one_of(body, "speed", &["standard"])?;
    one_of(body, "service_tier", &["auto", "standard_only"])?;
    one_of(body, "inference_geo", &["global", "us"])?;
    for tool in list(body.get("tools"), "tools")? {
        let tool = object(tool, "tools")?;
        // A server tool can run another model (the advisor), or reach out on its own.
        let kind = present(tool, "type")
            .map(|t| t.as_str().unwrap_or("?"))
            .unwrap_or("custom");
        let allowed = [
            "bash_",
            "text_editor_",
            "memory_",
            "tool_search_tool_",
            "web_search_",
            "web_fetch_",
        ];
        if kind != "custom" && !allowed.iter().any(|a| kind.starts_with(a)) {
            return Err(format!(
                "The tool \"{}\" is not allowed for guests",
                clip(kind)
            ));
        }
        if rules.limited && kind.starts_with("web_") {
            return Err("Web search and fetch are off in a sandbox with a spending limit".into());
        }
        if kind != "custom" && tool.contains_key("model") {
            return Err("A tool may not name a model".into());
        }
    }
    let named = match present(body, "output_config") {
        Some(config) => output_config(rules, config)?,
        None => false,
    };
    // Claude Code also sets the effort per message.
    for message in list(body.get("messages"), "messages")? {
        let message = object(message, "messages")?;
        known(
            message,
            &["role", "content", "output_config", "clear_at"],
            "The message field",
        )?;
        if let Some(config) = present(message, "output_config") {
            output_config(rules, config)?;
        }
    }
    let max = tokens(body, "max_tokens")?;
    if billable && max.is_none() {
        return Err("The request has no \"max_tokens\"".into());
    }
    if let Some(thinking) = present(body, "thinking") {
        let thinking = object(thinking, "thinking")?;
        known(
            thinking,
            &["type", "budget_tokens", "display"],
            "The thinking field",
        )?;
        one_of(
            thinking,
            "type",
            &["enabled", "disabled", "adaptive", "between_tools"],
        )?;
        if let Some(budget) = tokens(thinking, "budget_tokens")? {
            body["thinking"]["budget_tokens"] = json!(budget.min(most_thinking(rules)));
        }
    }
    if let Some(level) = state_effort(rules, model).filter(|_| !named) {
        let config = body.entry("output_config").or_insert_with(|| json!({}));
        if config.is_null() {
            *config = json!({});
        }
        config["effort"] = json!(level.max(Effort::Low).as_str());
    }
    Ok(max)
}

/// Whether the object names an effort.
fn output_config(rules: &Rules, config: &Value) -> Res<bool> {
    let config = object(config, "output_config")?;
    known(
        config,
        &["effort", "format", "task_budget"],
        "The output_config field",
    )?;
    match present(config, "effort") {
        Some(level) => effort(rules, level).map(|()| true),
        None => Ok(false),
    }
}

fn responses(rules: &Rules, model: &str, body: &mut Map<String, Value>) -> Res<Option<u64>> {
    known(body, RESPONSES_FIELDS, "The field")?;
    openai_tier(rules, body)?;
    if rules.limited {
        // What a search reads is billed on top, unseen. Codex offers the tool with every request,
        // so it is taken out instead of refused.
        if let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) {
            tools.retain(|t| {
                !t["type"]
                    .as_str()
                    .is_some_and(|t| t.starts_with("web_search"))
            });
        }
    }
    response_tools(body.get("tools"), rules.limited)?;
    let named = match present(body, "reasoning") {
        Some(reasoning) => reasoning_object(rules, reasoning)?,
        None => false,
    };
    match body.get("input") {
        None | Some(Value::Null | Value::String(_)) => {}
        input => {
            for item in list(input, "input")? {
                let item = object(item, "input")?;
                let kind = match present(item, "type") {
                    Some(kind) => kind.as_str().unwrap_or("?"),
                    None => "message",
                };
                if !RESPONSES_ITEMS.contains(&kind) {
                    return Err(format!(
                        "The input item \"{}\" is not allowed for guests",
                        clip(kind)
                    ));
                }
                match kind {
                    "configuration_update" => {
                        known(
                            item,
                            &["type", "id", "reasoning"],
                            "The configuration field",
                        )?;
                        if let Some(reasoning) = present(item, "reasoning") {
                            reasoning_object(rules, reasoning)?;
                        }
                    }
                    "additional_tools" | "tool_search_output" => {
                        response_tools(item.get("tools"), rules.limited)?;
                    }
                    _ => {}
                }
            }
        }
    }
    if let Some(level) = state_effort(rules, model).filter(|_| !named) {
        let reasoning = body.entry("reasoning").or_insert_with(|| json!({}));
        if reasoning.is_null() {
            *reasoning = json!({});
        }
        reasoning["effort"] = json!(level.as_str());
    }
    // Nothing a guest asks stays in the owner's account.
    body.insert("store".into(), json!(false));
    tokens(body, "max_output_tokens")
}

fn reasoning_object(rules: &Rules, reasoning: &Value) -> Res<bool> {
    let reasoning = object(reasoning, "reasoning")?;
    known(
        reasoning,
        &["effort", "summary", "generate_summary", "context", "mode"],
        "The reasoning field",
    )?;
    one_of(reasoning, "mode", &["standard"])?;
    match present(reasoning, "effort") {
        Some(level) => effort(rules, level).map(|()| true),
        None => Ok(false),
    }
}

/// Tools that run in the CLI, plus web search. The rest run other models, cost extra or reach
/// into the owner's account.
fn response_tools(tools: Option<&Value>, limited: bool) -> Res<()> {
    for tool in list(tools, "tools")? {
        let tool = object(tool, "tools")?;
        let kind = tool.get("type").and_then(Value::as_str).unwrap_or("?");
        match kind {
            "function" | "custom" | "local_shell" | "apply_patch" | "tool_search" => {}
            "web_search" | "web_search_2025_08_26" if !limited => {}
            "namespace" => response_tools(tool.get("tools"), limited)?,
            _ => {
                return Err(format!(
                    "The tool \"{}\" is not allowed for guests",
                    clip(kind)
                ))
            }
        }
    }
    Ok(())
}

/// Fast tiers cost a multiple. `auto` follows the owner's project settings, which can be fast.
fn openai_tier(rules: &Rules, body: &mut Map<String, Value>) -> Res<()> {
    one_of(body, "service_tier", &["auto", "default", "flex"])?;
    if rules.official && body.get("service_tier").and_then(Value::as_str) != Some("flex") {
        body.insert("service_tier".into(), json!("default"));
    }
    Ok(())
}

fn chat(rules: &Rules, model: &str, body: &mut Map<String, Value>) -> Res<Option<u64>> {
    known(body, CHAT_FIELDS, "The field")?;
    openai_tier(rules, body)?;
    if present(body, "n").is_some_and(|n| n.as_u64() != Some(1)) {
        return Err("Only one answer per request is allowed".into());
    }
    if let Some(modalities) = present(body, "modalities") {
        if modalities != &json!(["text"]) {
            return Err("Only text answers are allowed".into());
        }
    }
    for tool in list(body.get("tools"), "tools")? {
        if !matches!(tool["type"].as_str(), Some("function" | "custom")) {
            return Err("Only function tools are allowed for guests".into());
        }
    }
    let mut named = false;
    if let Some(level) = present(body, "reasoning_effort") {
        effort(rules, level)?;
        named = true;
    }
    // OpenRouter's spelling of the same field.
    if let Some(reasoning) = present(body, "reasoning") {
        let reasoning = object(reasoning, "reasoning")?;
        known(reasoning, &["effort"], "The reasoning field")?;
        if let Some(level) = present(reasoning, "effort") {
            effort(rules, level)?;
            named = true;
        }
    }
    if let Some(level) = state_effort(rules, model).filter(|_| !named) {
        body.insert("reasoning_effort".into(), json!(level.as_str()));
    }
    if body.contains_key("store") {
        body.insert("store".into(), json!(false));
    }
    if body.get("stream") == Some(&Value::Bool(true)) {
        // Without it a streamed answer does not say what it used.
        body.insert("stream_options".into(), json!({ "include_usage": true }));
    }
    let new = tokens(body, "max_completion_tokens")?;
    let old = tokens(body, "max_tokens")?;
    if new.is_some() && old.is_some() {
        return Err("Set only one of max_completion_tokens and max_tokens".into());
    }
    Ok(new.or(old))
}

fn gemini(
    rules: &Rules,
    model: &str,
    body: &mut Map<String, Value>,
    billable: bool,
) -> Res<Option<u64>> {
    // Antigravity labels its requests; only Google Cloud's own endpoint takes labels.
    body.remove("labels");
    known(body, GEMINI_FIELDS, "The field")?;
    if !billable {
        return Ok(None);
    }
    for tool in list(body.get("tools"), "tools")? {
        // Google's own tools are billed apart from the tokens the answer reports.
        known(
            object(tool, "tools")?,
            &["functionDeclarations"],
            "The tool",
        )?;
    }
    let config = body.entry("generationConfig").or_insert_with(|| json!({}));
    if config.is_null() {
        *config = json!({});
    }
    let config = config
        .as_object_mut()
        .ok_or("\"generationConfig\" is not an object")?;
    known(config, GEMINI_CONFIG_FIELDS, "The generationConfig field")?;
    if present(config, "candidateCount").is_some_and(|n| n.as_u64() != Some(1)) {
        return Err("Only one answer per request is allowed".into());
    }
    if let Some(modalities) = present(config, "responseModalities") {
        if modalities != &json!(["TEXT"]) {
            return Err("Only text answers are allowed".into());
        }
    }
    let max = tokens(config, "maxOutputTokens")?;
    let mut named = false;
    if let Some(thinking) = present(config, "thinkingConfig") {
        let thinking = object(thinking, "thinkingConfig")?;
        known(
            thinking,
            &["includeThoughts", "thinkingBudget", "thinkingLevel"],
            "The thinkingConfig field",
        )?;
        if let Some(level) = present(thinking, "thinkingLevel") {
            let level = level.as_str().unwrap_or("?").to_ascii_lowercase();
            effort(rules, &json!(level))?;
            named = true;
        }
        if let Some(budget) = present(thinking, "thinkingBudget").cloned() {
            // -1 lets the model choose, up to its own limit.
            let cap = most_thinking(rules);
            let budget = budget
                .as_i64()
                .ok_or("\"thinkingBudget\" is not a number")?;
            let budget = u64::try_from(budget).unwrap_or(cap).min(cap);
            config["thinkingConfig"]["thinkingBudget"] = json!(budget);
            named = true;
        }
    }
    if let Some(level) = state_effort(rules, model).filter(|_| !named) {
        let thinking = config.entry("thinkingConfig").or_insert_with(|| json!({}));
        if thinking.is_null() {
            *thinking = json!({});
        }
        let level = level.max(Effort::Minimal);
        thinking["thinkingLevel"] = json!(level.as_str().to_ascii_uppercase());
    }
    Ok(max)
}

/// Lowers what a request may write, for a guest near the spending limit.
pub fn cap_output(api: Api, checked: &mut Checked, cap: u64) {
    let body = &mut checked.body;
    match api {
        Api::Anthropic => {
            body["max_tokens"] = json!(cap);
            if let Some(budget) = body
                .pointer("/thinking/budget_tokens")
                .and_then(Value::as_u64)
            {
                if budget >= cap {
                    body["thinking"]["budget_tokens"] = json!(cap - 1);
                }
            }
        }
        Api::Responses => body["max_output_tokens"] = json!(cap),
        Api::Chat => {
            let key = if body.get("max_tokens").is_some_and(|v| !v.is_null()) {
                "max_tokens"
            } else {
                "max_completion_tokens"
            };
            body[key] = json!(cap);
        }
        Api::Gemini => body["generationConfig"]["maxOutputTokens"] = json!(cap),
    }
    checked.max_output = Some(cap);
}

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;
