//! What a plugin manifest may hold (`PluginManifestSchema` in packages/protocol). Checked in
//! full when a plugin is linked or installed; one that is installed already keeps running, and
//! what is wrong with it is logged.

use std::collections::HashSet;

use serde_json::{Map, Value};

use super::updates::{valid_id, CAPABILITIES};

const SCOPES: &[&str] = &["daemon", "client", "hybrid", "build"];
/// Capabilities and contributions API v1 does not have.
const V2_CAPABILITIES: [&str; 6] = [
    "agent.manage",
    "agent.permissions",
    "workspaces.read",
    "todos.read",
    "todos.write",
    "ui.external",
];
const TOOL_SCHEMA_MAX_BYTES: usize = 8192;

type Test = fn(&Value) -> bool;

/// A field, its test and the rule in words; `!` marks a required one.
type Fields = &'static [(&'static str, Test, &'static str)];
/// The lists in `contributes`: how many entries, the field that names one, and its fields.
const LISTS: &[(&str, usize, &str, Fields)] = &[
    ("commands", 50, "id", &[ID, TITLE, DESCRIPTION]),
    ("sessionActions", 20, "id", &[ID, TITLE, ICON]),
    ("panels", 20, "id", &[ID, TITLE, KIND]),
    ("views", 20, "id", &[ID, TITLE, ICON]),
    ("composerActions", 10, "id", &[ID, TITLE, ICON]),
    ("agentTools", 20, "id", &[ID, TITLE, TOOL_TEXT, TOOL_SCHEMA]),
    (
        "settings",
        100,
        "key",
        &[
            (
                "!key",
                |v| key(v, 64),
                "must be 1 to 64 letters, digits, `_`, `.` or `-`",
            ),
            TITLE,
            (
                "!type",
                |v| one_of(v, &["string", "secret", "number", "boolean", "select"]),
                "must be string, secret, number, boolean or select",
            ),
            DESCRIPTION,
            (
                "default",
                |v| !v.is_array() && !v.is_object(),
                "must be text, a number, true, false or null",
            ),
            ("required", Value::is_boolean, "must be true or false"),
            (
                "options",
                options,
                "must be a list of up to 100 { value, label }",
            ),
        ],
    ),
    (
        "themes",
        10,
        "id",
        &[
            ID,
            ("!label", |v| text(v, 1, 120), "must be 1 to 120 characters"),
            (
                "description",
                |v| text(v, 0, 200),
                "must be at most 200 characters",
            ),
            (
                "scheme",
                |v| one_of(v, &["dark", "light"]),
                "must be dark or light",
            ),
            (
                "extends",
                |v| text(v, 0, 64),
                "must be at most 64 characters",
            ),
            ("colors", theme_values, THEME_VALUES),
            ("tokens", theme_values, THEME_VALUES),
            ("syntax", theme_values, THEME_VALUES),
            ("terminal", theme_values, THEME_VALUES),
            (
                "css",
                |v| text(v, 0, 65536),
                "must be at most 65536 characters",
            ),
            (
                "components",
                |v| map_of(v, |v| text(v, 0, 32)),
                "must map names to at most 32 characters",
            ),
            ("layouts", layouts, "must be a list of up to 8 layout ids"),
            (
                "density",
                |v| one_of(v, &["compact", "comfortable", "airy"]),
                "must be compact, comfortable or airy",
            ),
        ],
    ),
    (
        "layouts",
        10,
        "id",
        &[
            ID,
            ("!label", |v| text(v, 1, 120), "must be 1 to 120 characters"),
            (
                "description",
                |v| text(v, 0, 200),
                "must be at most 200 characters",
            ),
            (
                "extends",
                |v| text(v, 0, 64),
                "must be at most 64 characters",
            ),
            ("nav", layout_place, LAYOUT_PLACE),
            ("sessions", layout_place, LAYOUT_PLACE),
            ("side", layout_place, LAYOUT_PLACE),
            ("header", layout_place, LAYOUT_PLACE),
            ("composer", layout_place, LAYOUT_PLACE),
            ("usage", layout_place, LAYOUT_PLACE),
            ("surface", layout_place, LAYOUT_PLACE),
            ("asidePlace", layout_place, LAYOUT_PLACE),
            ("aside", Value::is_boolean, "must be true or false"),
            ("columnSearch", Value::is_boolean, "must be true or false"),
            ("statusInColumn", Value::is_boolean, "must be true or false"),
            ("columnWidth", layout_size, LAYOUT_SIZE),
            ("railWidth", layout_size, LAYOUT_SIZE),
            ("timelineWidth", layout_size, LAYOUT_SIZE),
            ("gutter", layout_size, LAYOUT_SIZE),
            ("asideWidth", layout_size, LAYOUT_SIZE),
        ],
    ),
];
const LAYOUT_PLACE: &str = "must be at most 32 characters";
const LAYOUT_SIZE: &str = "must be a number from 0 to 4000";
/// Tabs of a plugin's page that `contributes.tabs` can place (`PLUGIN_BUILTIN_TABS`).
const BUILTIN_TABS: [&str; 7] = [
    "overview",
    "sessions",
    "settings",
    "permissions",
    "panels",
    "logs",
    "danger",
];
const THEME_VALUES: &str = "must map names to values without `;`, `{`, `}` or `<`";

type Field = (&'static str, Test, &'static str);
const ID: Field = (
    "!id",
    contribution_id,
    "must be 1 to 64 letters, digits, `_`, `.` or `-`, starting with a letter or digit",
);
const TITLE: Field = ("!title", |v| text(v, 1, 120), "must be 1 to 120 characters");
const DESCRIPTION: Field = (
    "description",
    |v| text(v, 0, 500),
    "must be at most 500 characters",
);
const ICON: Field = ("icon", |v| text(v, 0, 64), "must be at most 64 characters");
const KIND: Field = (
    "!kind",
    |v| one_of(v, &["list", "markdown", "form"]),
    "must be list, markdown or form",
);
const TOOL_TEXT: Field = (
    "!description",
    |v| text(v, 1, 1000),
    "must be 1 to 1000 characters",
);
const TOOL_SCHEMA: Field = (
    "inputSchema",
    |v| v.is_object() && v.to_string().len() <= TOOL_SCHEMA_MAX_BYTES,
    "must be an object of at most 8192 bytes",
);

const MANIFEST: Fields = &[
    (
        "!id",
        |v| v.as_str().is_some_and(valid_id),
        "must look like `acme.jira-links`",
    ),
    ("!name", |v| text(v, 1, 80), "must be 1 to 80 characters"),
    ("!version", version, "must look like `1.2.0`"),
    (
        "!apiVersion",
        |v| v.as_u64().is_some_and(|n| n > 0),
        "must be a whole number",
    ),
    (
        "!scope",
        |v| one_of(v, SCOPES),
        "must be daemon, client, hybrid or build",
    ),
    DESCRIPTION,
    (
        "author",
        |v| text(v, 0, 120),
        "must be at most 120 characters",
    ),
    ("homepage", homepage, "must be a web address"),
    (
        "license",
        |v| text(v, 0, 64),
        "must be at most 64 characters",
    ),
    ("entry", Value::is_object, "must be an object"),
    ("!capabilities", Value::is_array, "must be a list"),
    ("contributes", Value::is_object, "must be an object"),
];

/// Text of `min` to `max` characters, as JavaScript counts them.
fn text(v: &Value, min: usize, max: usize) -> bool {
    v.as_str()
        .is_some_and(|s| (min..=max).contains(&s.encode_utf16().count()))
}

fn one_of(v: &Value, allowed: &[&str]) -> bool {
    v.as_str().is_some_and(|s| allowed.contains(&s))
}

fn key(v: &Value, max: usize) -> bool {
    text(v, 1, max) && v.as_str().is_some_and(is_key)
}

fn is_key(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

/// 1.7 took no capitals here; they do no harm, and plugins in use have them.
fn contribution_id(v: &Value) -> bool {
    key(v, 64)
        && v.as_str()
            .is_some_and(|s| s.as_bytes()[0].is_ascii_alphanumeric())
}

/// `PLUGIN_VERSION_PATTERN`.
fn version(v: &Value) -> bool {
    let s = v.as_str().unwrap_or("");
    let (s, build) = s.split_once('+').map_or((s, None), |(s, b)| (s, Some(b)));
    let (core, pre) = s.split_once('-').map_or((s, None), |(s, p)| (s, Some(p)));
    let number = |n: &str| {
        !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && (n == "0" || !n.starts_with('0'))
    };
    let suffix = |s: Option<&str>| {
        s.is_none_or(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        })
    };
    text(v, 1, 64)
        && core.split('.').count() == 3
        && core.split('.').all(number)
        && suffix(pre)
        && suffix(build)
}

fn homepage(v: &Value) -> bool {
    let has_scheme = |s: &str| {
        s.split_once(':')
            .is_some_and(|(scheme, rest)| !scheme.is_empty() && is_key(scheme) && !rest.is_empty())
    };
    text(v, 1, 500) && v.as_str().is_some_and(has_scheme)
}

fn options(v: &Value) -> bool {
    let option = |o: &Value| o["value"].is_string() && o["label"].is_string();
    v.as_array()
        .is_some_and(|a| a.len() <= 100 && a.iter().all(option))
}

fn layouts(v: &Value) -> bool {
    v.as_array()
        .is_some_and(|a| a.len() <= 8 && a.iter().all(|l| text(l, 0, 32)))
}

fn map_of(v: &Value, test: Test) -> bool {
    let entry = |(k, v): (&String, &Value)| (1..=48).contains(&k.len()) && is_key(k) && test(v);
    v.as_object().is_some_and(|o| o.iter().all(entry))
}

/// A placement by name. The client ignores the ones it does not know, so a plugin written for a
/// newer app still installs.
fn layout_place(v: &Value) -> bool {
    text(v, 0, 32)
}

fn layout_size(v: &Value) -> bool {
    v.as_f64().is_some_and(|n| (0.0..=4000.0).contains(&n))
}

fn theme_values(v: &Value) -> bool {
    map_of(v, |v| {
        text(v, 0, 400)
            && v.as_str()
                .is_some_and(|s| !s.contains([';', '{', '}', '<']))
    })
}

/// `isSafeRelativePath`: inside the plugin.
pub fn safe_path(path: &str) -> bool {
    let drive = path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && path.as_bytes().get(1) == Some(&b':');
    !path.starts_with(['/', '\\']) && !drive && path.split(['/', '\\']).all(|part| part != "..")
}

fn fields(at: &str, o: &Map<String, Value>, fields: Fields, issues: &mut Vec<String>) {
    for (name, test, rule) in fields {
        let (name, required) = match name.strip_prefix('!') {
            Some(name) => (name, true),
            None => (*name, false),
        };
        match o.get(name) {
            None if required => issues.push(format!("{at}{name}: is required")),
            Some(v) if !test(v) => issues.push(format!("{at}{name}: {rule}")),
            _ => {}
        }
    }
}

/// What is wrong with `manifest`, as `field: why`.
pub fn issues(manifest: &Value) -> Vec<String> {
    let Some(m) = manifest.as_object() else {
        return vec!["(root): must be an object".into()];
    };
    let mut out = Vec::new();
    fields("", m, MANIFEST, &mut out);
    let scope = manifest["scope"].as_str().unwrap_or("");
    let api = manifest["apiVersion"].as_u64().unwrap_or(0);

    for entry in ["daemon", "client"] {
        match manifest["entry"].get(entry) {
            None if scope == entry || scope == "hybrid" => {
                out.push(format!("entry.{entry}: scope \"{scope}\" requires it"));
            }
            Some(v) if !text(v, 1, 256) || !v.as_str().is_some_and(safe_path) => {
                out.push(format!(
                    "entry.{entry}: must be a relative path inside the plugin"
                ));
            }
            _ => {}
        }
    }

    let capabilities = manifest["capabilities"].as_array();
    let capabilities: Vec<&Value> = capabilities.into_iter().flatten().collect();
    for c in capabilities.iter().filter(|c| !one_of(c, &CAPABILITIES)) {
        out.push(format!("capabilities: unknown capability {c}"));
    }
    if has_duplicates(&capabilities) {
        out.push("capabilities: duplicate capability".into());
    }
    let has = |c: &str| capabilities.iter().any(|v| **v == c);
    if api == 1 {
        for c in V2_CAPABILITIES.into_iter().filter(|c| has(c)) {
            out.push(format!("apiVersion: capability {c} needs apiVersion 2"));
        }
    }

    let contributes = &manifest["contributes"];
    let mut listed = |name: &str, max: usize| -> Vec<&Value> {
        match contributes.get(name) {
            None => Vec::new(),
            Some(Value::Array(list)) if list.len() <= max => list.iter().collect(),
            Some(_) => {
                out.push(format!(
                    "contributes.{name}: must be a list of at most {max}"
                ));
                Vec::new()
            }
        }
    };
    let features = listed("features", 1);
    let tabs = listed("tabs", 30);
    let lists: Vec<_> = LISTS
        .iter()
        .map(|(name, max, id, fields)| (*name, listed(name, *max), *id, *fields))
        .collect();
    if features.iter().any(|f| **f != "companion") {
        out.push("contributes.features: must be companion".into());
    }
    let mut panels = Vec::new();
    for (name, list, id, rules) in lists {
        for (i, entry) in list.iter().enumerate() {
            let at = format!("contributes.{name}.{i}");
            match entry.as_object() {
                Some(o) => fields(&format!("{at}."), o, rules, &mut out),
                None => out.push(format!("{at}: must be an object")),
            }
        }
        let ids: Vec<&Value> = list.iter().filter_map(|entry| entry.get(id)).collect();
        if has_duplicates(&ids) {
            out.push(format!("contributes.{name}: duplicate {name} id"));
        }
        if list.is_empty() {
            continue;
        }
        let needs = match name {
            "themes" | "layouts" => "ui.contribute",
            "views" => "ui.view",
            "settings" => "settings.store",
            _ => "rpc",
        };
        // A composer button also calls the plugin.
        let also = (name == "composerActions").then_some("composer");
        for needs in std::iter::once(needs).chain(also).filter(|c| !has(c)) {
            out.push(format!(
                "capabilities: {name} contributions require the \"{needs}\" capability"
            ));
        }
        match name {
            "panels" => panels = ids,
            "views" => {
                if !matches!(scope, "client" | "hybrid") {
                    out.push(
                        "contributes.views: need a client entry (scope client or hybrid)".into(),
                    );
                }
                if ids.iter().any(|id| panels.contains(id)) {
                    out.push("contributes.views: a view id must not repeat a panel id".into());
                }
            }
            "agentTools" if api == 1 => {
                out.push("apiVersion: agentTools contributions need apiVersion 2".into());
            }
            _ => {}
        }
    }
    tab_issues(contributes, &tabs, &mut out);
    out
}

/// `contributes.tabs`: a built-in tab, `view:<id>`, or a tab of the plugin's own panels and
/// commands.
fn tab_issues(contributes: &Value, tabs: &[&Value], out: &mut Vec<String>) {
    let declares = |list: &str, id: &str| {
        let list = contributes[list].as_array();
        list.is_some_and(|l| l.iter().any(|e| e["id"] == id))
    };
    let mut seen = HashSet::new();
    for (i, tab) in tabs.iter().enumerate() {
        let at = format!("contributes.tabs.{i}");
        let id = match tab {
            Value::String(name) => {
                let known = match name.strip_prefix("view:") {
                    Some(view) => declares("views", view),
                    None => BUILTIN_TABS.contains(&name.as_str()),
                };
                if !known {
                    out.push(format!("{at}: there is no tab {name}"));
                }
                name.clone()
            }
            Value::Object(o) => {
                fields(&format!("{at}."), o, &[ID, TITLE], out);
                let mut placed = 0;
                for (key, lists) in [
                    ("panels", &["panels"][..]),
                    ("commands", &["commands", "sessionActions"][..]),
                ] {
                    let Some(ids) = o.get(key) else { continue };
                    let Some(ids) = ids.as_array().filter(|a| a.len() <= 70) else {
                        out.push(format!("{at}.{key}: must be a list of at most 70"));
                        continue;
                    };
                    placed += ids.len();
                    for id in ids {
                        let name = id.as_str().unwrap_or("");
                        if !lists.iter().any(|l| declares(l, name)) {
                            out.push(format!("{at}.{key}: {id} is not declared"));
                        }
                    }
                }
                if placed == 0 {
                    out.push(format!("{at}: needs panels or commands"));
                }
                format!("tab:{}", tab["id"].as_str().unwrap_or(""))
            }
            _ => {
                out.push(format!("{at}: must be a tab name or an object"));
                continue;
            }
        };
        if !seen.insert(id) {
            out.push(format!("{at}: this tab is listed twice"));
        }
    }
}

fn has_duplicates(values: &[&Value]) -> bool {
    let mut seen = HashSet::new();
    values
        .iter()
        .filter_map(|v| v.as_str())
        .any(|v| !seen.insert(v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn valid() -> Value {
        json!({
            "id": "acme.jira-links", "name": "Jira", "version": "1.2.0-beta.1", "apiVersion": 2,
            "scope": "hybrid", "homepage": "https://acme.test", "future": 1,
            "entry": { "daemon": "dist/daemon.js", "client": "dist/client.js" },
            "capabilities": ["rpc", "ui.view", "ui.contribute", "settings.store", "composer"],
            "contributes": {
                "commands": [{ "id": "acme.jira-links.open", "title": "Open" }],
                "panels": [{ "id": "p", "title": "P", "kind": "list" }],
                "views": [{ "id": "v", "title": "V" }],
                "composerActions": [{ "id": "c", "title": "C" }],
                "agentTools": [{ "id": "t", "title": "T", "description": "d",
                    "inputSchema": { "type": "object" } }],
                "settings": [{ "key": "Token", "title": "Token", "type": "secret", "default": null }],
                "themes": [{ "id": "night", "label": "Night", "colors": { "accent": "#fff" } }],
                "layouts": [{ "id": "wide", "label": "Wide", "extends": "tabs", "nav": "dock",
                    "aside": true, "columnWidth": 320 }],
                "features": ["companion"],
                "tabs": [{ "id": "p", "title": "P", "panels": ["p"],
                    "commands": ["acme.jira-links.open"] }, "view:v", "settings"],
            },
        })
    }

    #[test]
    fn manifests_in_use_pass() {
        assert_eq!(issues(&valid()), Vec::<String>::new());
        let ours = include_str!("../../../../plugins/ftm/frogg-plugin.json");
        let ours: Value = serde_json::from_str(ours).unwrap();
        assert_eq!(issues(&ours), Vec::<String>::new());
    }

    #[test]
    fn each_mistake_names_its_field() {
        for (path, value, field) in [
            ("/id", json!("Acme.x"), "id"),
            ("/id", json!("acme"), "id"),
            ("/id", json!("acme.../x"), "id"),
            ("/version", json!("1.2"), "version"),
            ("/version", json!("01.2.0"), "version"),
            ("/scope", json!("server"), "scope"),
            ("/homepage", json!("acme"), "homepage"),
            ("/capabilities", json!(["rpc", "root"]), "capabilities"),
            ("/entry/daemon", json!("../x.js"), "entry.daemon"),
            ("/entry", json!({ "daemon": "a.js" }), "entry.client"),
            (
                "/contributes/settings/0",
                json!({ "key": "a", "type": "string" }),
                "contributes.settings.0.title",
            ),
            (
                "/contributes/settings/0/type",
                json!("text"),
                "contributes.settings.0.type",
            ),
            (
                "/contributes/panels/0/kind",
                json!("web"),
                "contributes.panels.0.kind",
            ),
            ("/contributes/panels/0/id", json!("v"), "contributes.views"),
            ("/contributes/commands", json!({}), "contributes.commands"),
            (
                "/contributes/themes/0/colors",
                json!({ "a": "red; x" }),
                "contributes.themes.0.colors",
            ),
            (
                "/contributes/layouts/0/columnWidth",
                json!("320px"),
                "contributes.layouts.0.columnWidth",
            ),
            (
                "/contributes/layouts/0/label",
                json!(""),
                "contributes.layouts.0.label",
            ),
            (
                "/contributes/features",
                json!(["other"]),
                "contributes.features",
            ),
            ("/contributes/tabs", json!({}), "contributes.tabs"),
            ("/contributes/tabs/1", json!("view:x"), "contributes.tabs.1"),
            ("/contributes/tabs/1", json!("about"), "contributes.tabs.1"),
            (
                "/contributes/tabs/1",
                json!("settings"),
                "contributes.tabs.2",
            ),
            ("/contributes/tabs/1", json!(1), "contributes.tabs.1"),
            (
                "/contributes/tabs/0/title",
                json!(""),
                "contributes.tabs.0.title",
            ),
            (
                "/contributes/tabs/0/panels",
                json!(["x"]),
                "contributes.tabs.0.panels",
            ),
            (
                "/contributes/tabs/0",
                json!({ "id": "e", "title": "E" }),
                "contributes.tabs.0",
            ),
            ("/apiVersion", json!(1), "apiVersion"),
        ] {
            let mut manifest = valid();
            *manifest.pointer_mut(path).unwrap() = value;
            let found = issues(&manifest);
            let named = found.iter().any(|i| i.starts_with(&format!("{field}: ")));
            assert!(named, "{path}: {found:?}");
        }
        let mut twice = valid();
        twice["contributes"]["tabs"] = json!([]);
        let list = twice.pointer_mut("/contributes/commands").unwrap();
        *list = json!([{ "id": "a", "title": "A" }, { "id": "a", "title": "B" }]);
        assert_eq!(
            issues(&twice),
            ["contributes.commands: duplicate commands id"]
        );
        let mut bare = valid();
        bare["capabilities"] = json!([]);
        assert_eq!(issues(&bare).len(), 9, "{:?}", issues(&bare));
    }
}
