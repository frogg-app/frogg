//! Both Claude providers, given the same launch settings, start Claude the same way.
//!
//! `cases.json` is written by hand. `requests.json` is what the sidecar is asked for, checked
//! here; `launches.json` is what it then starts, written and checked by
//! `packages/server/src/server/agent/provider-sidecar.launch.test.ts`, which also says how to
//! regenerate both. The native provider has to match that.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{json, Map, Value};

use super::provider::{ProviderSpec, TurnInput};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/claude-launch")
        .join(name)
}

fn read(name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(fixture(name)).unwrap()).unwrap()
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned)
}

fn input(case: &Value) -> TurnInput {
    let config = case["config"].clone();
    let env = case["env"].as_object().into_iter().flatten();
    let mut input = TurnInput {
        agent_id: text(&case["agentId"]).unwrap_or("agent-1".into()),
        cwd: "/tmp".into(),
        prompt: "hi".into(),
        model: text(&config["model"]),
        mode_id: text(&config["modeId"]),
        thinking_option_id: text(&config["thinkingOptionId"]),
        provider_options: config.get("providerOptions").cloned(),
        session_id: text(&case["resume"]).unwrap_or_default(),
        persistence: text(&case["resume"])
            .map(|id| json!({ "provider": "claude", "sessionId": id, "nativeHandle": id })),
        mcp_servers: case.get("mcpServers").cloned(),
        auto_compact_window: case["autoCompactWindow"].as_u64(),
        env: env.map(|(k, v)| (k.clone(), text(v).unwrap())).collect(),
        config,
        ..Default::default()
    };
    if super::chat::enforced(&input.config) {
        super::chat::apply(&mut input);
    }
    input
}

fn name(case: &Value) -> String {
    text(&case["name"]).unwrap()
}

#[test]
fn claude_launch_requests_to_the_sidecar() {
    let mut requests = Map::new();
    for case in read("cases.json").as_array().unwrap() {
        let mut request = super::sidecar::launch_request(&input(case), case.get("skills").cloned());
        // The build limits of this machine come with it.
        let env = request["env"].as_object_mut().unwrap();
        env.retain(|k, _| case["env"].get(k).is_some());
        requests.insert(name(case), request);
    }
    let requests = Value::Object(requests);
    if std::env::var("FROGG_WRITE_CLAUDE_LAUNCHES").is_ok_and(|v| v == "1") {
        let json = serde_json::to_string_pretty(&requests).unwrap() + "\n";
        std::fs::write(fixture("requests.json"), json).unwrap();
    }
    assert_eq!(requests, read("requests.json"));
}

/// The arguments by flag, as their order and `--a=b` against `--a b` make no difference.
/// A flag given more than once has all its values.
fn flags(args: &[String]) -> BTreeMap<String, Vec<Value>> {
    let mut flags: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        assert!(arg.starts_with("--"), "{arg} is not a flag");
        let (flag, value) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_owned())),
            None => (
                arg.as_str(),
                args.next_if(|next| !next.starts_with("--")).cloned(),
            ),
        };
        let value = match (flag, value) {
            (_, None) => Value::Null,
            ("--settings" | "--mcp-config", Some(v)) => serde_json::from_str(&v).unwrap(),
            (_, Some(v)) => json!(v),
        };
        flags.entry(flag.into()).or_default().push(value);
    }
    // Only the native provider says that fast mode is off, so that Claude's own settings do
    // not turn it on.
    if let Some(settings) = flags.get_mut("--settings") {
        let map = settings[0].as_object_mut().unwrap();
        if map.get("fastMode") == Some(&json!(false)) {
            map.remove("fastMode");
        }
        if map.is_empty() {
            flags.remove("--settings");
        }
    }
    // Claude heeds it only with `--print`: both providers delete the transcript afterwards.
    flags.remove("--no-session-persistence");
    flags
}

/// An `initialize` request without what says nothing: nulls and an empty prompt.
fn said(v: &Value) -> Value {
    match v {
        Value::Object(map) => map
            .iter()
            .filter(|(_, v)| !v.is_null() && **v != json!(""))
            .map(|(k, v)| (k.clone(), said(v)))
            .collect::<Map<_, _>>()
            .into(),
        Value::Array(items) => items.iter().map(said).collect(),
        _ => v.clone(),
    }
}

#[test]
fn claude_launches_the_same_from_both_providers() {
    super::claude_history::record_fast_models(["claude-opus-9".into()]);
    let launches = read("launches.json");
    let mut wrong = Vec::new();
    for case in read("cases.json").as_array().unwrap() {
        let spec = ProviderSpec {
            id: "claude".into(),
            extends: "claude".into(),
            command: Some(vec!["claude".into()]),
            disallowed_tools: case["disallowedTools"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(text)
                .collect(),
            ..Default::default()
        };
        let input = input(case);
        let (args, env, initialize) =
            super::claude_native::launch(&spec, &input, case.get("skills").cloned());
        let sidecar = &launches[name(case)];
        let theirs: Vec<String> = serde_json::from_value(sidecar["args"].clone()).unwrap();
        let (ours, theirs) = (flags(&args), flags(&theirs));
        for flag in ours
            .keys()
            .chain(theirs.keys().filter(|f| !ours.contains_key(*f)))
        {
            if ours.get(flag) != theirs.get(flag) {
                let (ours, theirs) = (ours.get(flag), theirs.get(flag));
                wrong.push(format!(
                    "{}: {flag}\n  native  {ours:?}\n  sidecar {theirs:?}",
                    name(case)
                ));
            }
        }
        let env: BTreeMap<_, _> = env.into_iter().collect();
        for (key, value) in sidecar["env"].as_object().unwrap() {
            if env.get(key) != text(value).as_ref() {
                wrong.push(format!(
                    "{}: {key} is {:?}, not {value}",
                    name(case),
                    env.get(key)
                ));
            }
        }
        if said(&initialize) != said(&sidecar["initialize"]) {
            let theirs = &sidecar["initialize"];
            wrong.push(format!(
                "{}: initialize\n  native  {initialize}\n  sidecar {theirs}",
                name(case)
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
