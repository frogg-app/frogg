use super::*;

fn rules(api: Api, model: &str, max_effort: Effort) -> Rules {
    Rules {
        api,
        models: vec![model.into()],
        max_effort: Some(max_effort),
        official: true,
        local: false,
        limited: false,
    }
}

fn send(rules: &Rules, path: &str, body: Value) -> Res<Checked> {
    let (path, query) = match path.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path, None),
    };
    check(
        rules,
        "POST",
        path,
        query,
        None,
        body.to_string().as_bytes(),
    )
}

/// Each adapter with a request at the highest allowed level, and the places a level can sit.
type Case = (Rules, &'static str, Value, Vec<&'static str>);

fn cases() -> Vec<Case> {
    vec![
        (
            rules(Api::Anthropic, "claude-opus-5-6", Effort::Medium),
            "/v1/messages",
            json!({ "model": "claude-opus-5-6", "max_tokens": 10, "stream": true,
                "output_config": { "effort": "medium" }, "thinking": { "type": "adaptive" },
                "messages": [{ "role": "user", "content": "hi" },
                    { "role": "system", "content": [], "output_config": { "effort": "low" } }] }),
            vec!["/output_config/effort", "/messages/1/output_config/effort"],
        ),
        (
            rules(Api::Responses, "gpt-5.5", Effort::Medium),
            "/v1/responses",
            json!({ "model": "gpt-5.5", "stream": true, "reasoning": { "effort": "medium" },
                "input": [{ "role": "user", "content": "hi" },
                    { "type": "configuration_update", "reasoning": { "effort": "low" } }] }),
            vec!["/reasoning/effort", "/input/1/reasoning/effort"],
        ),
        (
            rules(Api::Chat, "gpt-5.5", Effort::Medium),
            "/v1/chat/completions",
            json!({ "model": "gpt-5.5", "stream": true, "reasoning_effort": "medium",
                "reasoning": { "effort": "low" },
                "messages": [{ "role": "user", "content": "hi" }] }),
            vec!["/reasoning_effort", "/reasoning/effort"],
        ),
        (
            rules(Api::Gemini, "gemini-4-neon", Effort::Medium),
            "/v1beta/models/gemini-4-neon:streamGenerateContent?alt=sse",
            json!({ "contents": [{ "role": "user", "parts": [{ "text": "hi" }] }],
                "generationConfig": { "thinkingConfig": { "thinkingLevel": "MEDIUM" } } }),
            vec!["/generationConfig/thinkingConfig/thinkingLevel"],
        ),
    ]
}

#[test]
fn every_adapter_passes_an_allowed_request() {
    for (rules, path, body, _) in cases() {
        let checked = send(&rules, path, body).unwrap();
        assert!(checked.stream && checked.billable, "{:?}", rules.api);
        assert_eq!(checked.model, rules.models[0]);
    }
}

#[test]
fn every_adapter_refuses_another_model() {
    for (mut rules, path, body, _) in cases() {
        rules.models = vec!["another".into()];
        let error = send(&rules, path, body).unwrap_err();
        assert!(error.contains("not allowed for this guest"), "{error}");
    }
}

#[test]
fn every_adapter_refuses_a_higher_or_unknown_effort_wherever_it_sits() {
    for (rules, path, body, places) in cases() {
        for place in places {
            for level in [json!("high"), json!("ultra"), json!(4)] {
                let mut body = body.clone();
                *body.pointer_mut(place).unwrap() = level.clone();
                let error = send(&rules, path, body).unwrap_err();
                assert!(
                    error.contains("above this guest's") || error.contains("not one this gateway"),
                    "{:?} {place} {level}: {error}",
                    rules.api
                );
            }
        }
    }
}

#[test]
fn every_adapter_refuses_a_field_it_does_not_know() {
    for (rules, path, mut body, _) in cases() {
        body["reasoning_boost"] = json!(true);
        let error = send(&rules, path, body).unwrap_err();
        assert!(error.contains("reasoning_boost"), "{error}");
    }
}

#[test]
fn a_request_that_names_no_effort_gets_the_highest_allowed() {
    for (rules, path, mut body, places) in cases() {
        match rules.api {
            Api::Gemini => body["generationConfig"] = json!({}),
            Api::Chat => {
                body.as_object_mut().unwrap().remove("reasoning_effort");
                body.as_object_mut().unwrap().remove("reasoning");
            }
            Api::Anthropic => body["output_config"] = Value::Null,
            Api::Responses => body["reasoning"] = json!({ "summary": "auto" }),
        }
        let checked = send(&rules, path, body).unwrap();
        let stated = checked.body.pointer(places[0]).unwrap().as_str().unwrap();
        assert_eq!(stated.to_lowercase(), "medium", "{:?}", rules.api);
    }
}

#[test]
fn models_without_levels_are_not_given_one_and_budgets_are_capped() {
    let rules = rules(Api::Anthropic, "claude-haiku-4-5", Effort::Low);
    let body = json!({ "model": "claude-haiku-4-5-20251001", "max_tokens": 32000,
        "thinking": { "type": "enabled", "budget_tokens": 31999 },
        "messages": [{ "role": "user", "content": "hi" }] });
    let checked = send(&rules, "/v1/messages", body).unwrap();
    assert!(checked.body.get("output_config").is_none());
    assert_eq!(checked.body["thinking"]["budget_tokens"], 4096);
}

#[test]
fn ways_round_the_model_list_and_the_price_are_refused() {
    let claude = |extra: Value| {
        let mut body = json!({ "model": "claude-opus-5-6", "max_tokens": 10, "messages": [] });
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        send(
            &rules(Api::Anthropic, "claude-opus-5-6", Effort::Max),
            "/v1/messages",
            body,
        )
    };
    assert!(claude(json!({})).is_ok());
    for extra in [
        json!({ "speed": "fast" }),
        json!({ "fallbacks": "default" }),
        json!({ "mcp_servers": [] }),
        json!({ "container": "c" }),
        json!({ "thread": {} }),
        json!({ "tools": [{ "type": "advisor_20260301", "name": "advisor", "model": "claude-fable-5-2" }] }),
        json!({ "tools": [{ "type": "web_search_20260318", "name": "w", "model": "x" }] }),
        json!({ "thinking": { "type": "enabled", "budget_tokens": 1024, "effort": "max" } }),
        json!({ "messages": [{ "role": "user", "content": "x", "model": "claude-fable-5-2" }] }),
    ] {
        assert!(claude(extra.clone()).is_err(), "{extra}");
    }
    let codex = |extra: Value| {
        let mut body = json!({ "model": "gpt-5.5", "input": "hi" });
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        send(
            &rules(Api::Responses, "gpt-5.5", Effort::Max),
            "/v1/responses",
            body,
        )
    };
    let plain = codex(json!({})).unwrap().body;
    assert_eq!(
        (&plain["store"], &plain["service_tier"]),
        (&json!(false), &json!("default"))
    );
    for extra in [
        json!({ "service_tier": "priority" }),
        json!({ "previous_response_id": "resp_1" }),
        json!({ "prompt": { "id": "pmpt_1" } }),
        json!({ "background": true }),
        json!({ "reasoning": { "mode": "pro" } }),
        json!({ "reasoning": { "experimental": { "persistent": { "deadline": "24h" } } } }),
        json!({ "tools": [{ "type": "image_generation" }] }),
        json!({ "tools": [{ "type": "namespace", "tools": [{ "type": "mcp" }] }] }),
        json!({ "input": [{ "type": "item_reference", "id": "x" }] }),
        json!({ "input": [{ "type": "additional_tools", "tools": [{ "type": "code_interpreter" }] }] }),
        json!({ "input": [{ "type": "configuration_update", "tools": { "replace": [] } }] }),
    ] {
        assert!(codex(extra.clone()).is_err(), "{extra}");
    }
}

#[test]
fn only_the_model_endpoints_are_reachable() {
    for (api, model, path) in [
        (Api::Anthropic, "m", "/v1/messages/batches"),
        (Api::Anthropic, "m", "/v1/files"),
        (Api::Anthropic, "m", "/v1/messages/../files"),
        (Api::Responses, "m", "/v1/responses/compact"),
        (Api::Responses, "m", "/v1/chat/completions"),
        (Api::Chat, "m", "/v1/models"),
        (Api::Gemini, "m", "/v1beta/models/m:batchGenerateContent"),
        (
            Api::Gemini,
            "m",
            "/v1beta/models/../files/m:generateContent",
        ),
        (Api::Gemini, "m", "/v1beta/models/m:streamGenerateContent"),
    ] {
        let rules = rules(api, model, Effort::Max);
        assert!(
            send(&rules, path, json!({ "model": "m" })).is_err(),
            "{path}"
        );
    }
    let r = rules(Api::Anthropic, "m", Effort::Max);
    assert!(check(&r, "GET", "/v1/messages", None, None, b"{}").is_err());
}

#[test]
fn a_repeated_key_cannot_hide_a_model() {
    let r = rules(Api::Anthropic, "good", Effort::Max);
    let body = br#"{"model":"bad","model":"good","max_tokens":1,"messages":[]}"#;
    let checked = check(&r, "POST", "/v1/messages", None, None, body).unwrap();
    assert_eq!(checked.body["model"], "good");
    assert_eq!(checked.body.to_string().matches("model").count(), 1);
}

#[test]
fn unknown_betas_are_dropped() {
    let kept = betas("claude-code-20250219,inline-tools-2026-09-15, effort-2025-11-24,server-side-fallback-2026-07-01");
    assert_eq!(
        kept.as_deref(),
        Some("claude-code-20250219,effort-2025-11-24")
    );
    assert_eq!(betas("fast-mode-2026-02-01"), None);
}

#[test]
fn output_is_capped_where_each_api_reads_it() {
    for (rules, path, body, _) in cases() {
        let mut checked = send(&rules, path, body).unwrap();
        cap_output(rules.api, &mut checked, 7);
        let place = match rules.api {
            Api::Anthropic => "/max_tokens",
            Api::Responses => "/max_output_tokens",
            Api::Chat => "/max_completion_tokens",
            Api::Gemini => "/generationConfig/maxOutputTokens",
        };
        assert_eq!(checked.body.pointer(place), Some(&json!(7)));
    }
}

#[test]
fn without_a_highest_level_no_level_may_be_named() {
    for (mut rules, path, mut body, places) in cases() {
        rules.max_effort = None;
        assert!(send(&rules, path, body.clone()).is_err(), "{:?}", rules.api);
        match rules.api {
            Api::Gemini => body["generationConfig"] = json!({}),
            Api::Chat => {
                body.as_object_mut().unwrap().remove("reasoning_effort");
                body.as_object_mut().unwrap().remove("reasoning");
            }
            Api::Anthropic => {
                body["output_config"] = Value::Null;
                body["messages"] = json!([]);
            }
            Api::Responses => {
                body["reasoning"] = Value::Null;
                body["input"] = json!("hi");
            }
        }
        let checked = send(&rules, path, body).unwrap();
        assert!(checked.body.pointer(places[0]).is_none(), "nothing added");
    }
}

#[test]
fn with_a_limit_nothing_of_unknown_size_is_sent() {
    let refused = |api, model: &str, path: &str, body: Value| {
        let mut rules = rules(api, model, Effort::Max);
        let fine = send(&rules, path, body.clone());
        assert!(fine.is_ok(), "without a limit: {fine:?}");
        rules.limited = true;
        assert!(send(&rules, path, body.clone()).is_err(), "{body}");
    };
    let claude = |content: Value| {
        json!({ "model": "claude-opus-5-6", "max_tokens": 9,
            "messages": [{ "role": "user", "content": [content] }] })
    };
    for source in [
        json!({ "type": "url", "url": "https://x/y.pdf" }),
        json!({ "type": "file", "file_id": "file_1" }),
    ] {
        for kind in ["image", "document"] {
            let nested = json!({ "type": "tool_result", "tool_use_id": "t",
                "content": [{ "type": kind, "source": source }] });
            for block in [json!({ "type": kind, "source": source }), nested] {
                let body = claude(block);
                refused(Api::Anthropic, "claude-opus-5-6", "/v1/messages", body);
            }
        }
    }
    let mut search = claude(json!({ "type": "text", "text": "x" }));
    search["tools"] = json!([{ "type": "web_fetch_20260318", "name": "web_fetch" }]);
    refused(Api::Anthropic, "claude-opus-5-6", "/v1/messages", search);
    for item in [
        json!({ "type": "input_image", "image_url": "https://x/y.png" }),
        json!({ "type": "input_file", "file_url": "https://x/y.pdf" }),
        json!({ "type": "input_file", "file_id": "file_1" }),
    ] {
        let body = json!({ "model": "gpt-5.5", "input": [{ "role": "user", "content": [item] }] });
        refused(Api::Responses, "gpt-5.5", "/v1/responses", body);
    }
    let picture = json!({ "type": "image_url", "image_url": { "url": "https://x/y.png" } });
    let body =
        json!({ "model": "gpt-5.5", "messages": [{ "role": "user", "content": [picture] }] });
    refused(Api::Chat, "gpt-5.5", "/v1/chat/completions", body);
    for part in [
        json!({ "fileData": { "fileUri": "https://x" } }),
        json!({ "file_data": { "file_uri": "https://x" } }),
    ] {
        let body = json!({ "contents": [{ "parts": [part] }] });
        let path = "/v1beta/models/gemini-4-neon:generateContent";
        refused(Api::Gemini, "gemini-4-neon", path, body);
    }
}

#[test]
fn with_a_limit_codex_loses_its_search_tool() {
    let mut rules = rules(Api::Responses, "gpt-5.5", Effort::Max);
    let body = json!({ "model": "gpt-5.5", "input": "x",
        "tools": [{ "type": "web_search" }, { "type": "function", "name": "f" }] });
    let count = |c: Checked| c.body["tools"].as_array().unwrap().len();
    let path = "/v1/responses";
    assert_eq!(count(send(&rules, path, body.clone()).unwrap()), 2);
    rules.limited = true;
    assert_eq!(count(send(&rules, path, body).unwrap()), 1);
    let hidden = json!({ "model": "gpt-5.5", "input": [
        { "type": "additional_tools", "tools": [{ "type": "web_search" }] }] });
    assert!(send(&rules, path, hidden).is_err());
}

#[test]
fn pictures_and_documents_sent_along_are_counted() {
    let mut rules = rules(Api::Anthropic, "claude-opus-5-6", Effort::Max);
    rules.limited = true;
    let data = |kind: &str| json!({ "type": kind, "source": { "type": "base64", "data": "AA" } });
    // A tool may well take an argument called file_id.
    let call = json!({ "type": "tool_use", "id": "t", "name": "n", "input": { "file_id": "x" } });
    let body = json!({ "model": "claude-opus-5-6", "max_tokens": 9, "messages": [
            { "role": "user", "content": [data("image"), data("document")] },
            { "role": "assistant", "content": [call] } ],
        "system": [{ "type": "text", "text": "x",
            "cache_control": { "type": "ephemeral", "ttl": "1h" } }] });
    let checked = send(&rules, "/v1/messages", body).unwrap();
    assert_eq!(checked.media_tokens, PICTURE + DOCUMENT);
    assert!(checked.long_cache);
}
