//! Port of `skills/catalog.ts` and `skills/built-in.ts`: the daemon's own skills, rendered for
//! this brand under `$FROGG_HOME/skills/built-in`, the owner's on/off choices in
//! `$FROGG_HOME/skills.json`, the `daemon.skills.*` RPCs, and the launch policy native Claude and
//! Codex launches apply. The templates come from `built-in.json`, generated from built-in.ts and
//! checked by `skills/built-in-json.test.ts`. Served when native agents own launches.

pub mod retired;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::branding;
use crate::store::atomic::write_json_atomic;

#[derive(Deserialize)]
struct Template {
    name: String,
    description: String,
    body: String,
}

pub struct Brand {
    pub id: String,
    pub full_name: String,
    pub cli_name: String,
    pub env_prefix: String,
    pub docs_url: String,
}

impl Brand {
    pub fn current() -> Self {
        Self {
            id: branding::ID.into(),
            full_name: branding::FULL_NAME.into(),
            cli_name: branding::CLI_NAME.into(),
            env_prefix: branding::ENV_PREFIX.into(),
            docs_url: branding::DOCS_URL.into(),
        }
    }

    fn render(&self, template: &str) -> String {
        template
            .replace("{{product}}", &self.full_name)
            .replace("{{cli}}", &self.cli_name)
            .replace("{{env}}", &self.env_prefix)
            .replace("{{docs}}", self.docs_url.trim_end_matches('/'))
    }
}

#[derive(Debug, Clone)]
pub struct Rendered {
    pub name: String,
    pub description: String,
    pub claude_name: String,
    pub codex_name: String,
    pub claude_path: PathBuf,
    pub codex_path: PathBuf,
}

pub struct RenderedSet {
    pub claude_plugin_dir: PathBuf,
    pub codex_root: PathBuf,
    pub skills: Vec<Rendered>,
}

fn skill_file(name: &str, description: &str, body: &str) -> String {
    format!(
        "---\nname: {name}\ndescription: {}\n---\n\n{body}",
        serde_json::to_string(description).expect("a string serializes")
    )
}

/// `renderBuiltInSkills`: replaces `root` with this brand's skills.
pub fn render(root: &Path, brand: &Brand) -> std::io::Result<RenderedSet> {
    let templates: Vec<Template> =
        serde_json::from_str(include_str!("built-in.json")).expect("built-in.json is valid");
    let claude_plugin_dir = root.join("claude-plugin");
    let codex_root = root.join("codex");
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir_all(claude_plugin_dir.join(".claude-plugin"))?;
    let manifest = json!({
        "name": brand.id,
        "version": "1.0.0",
        "description": format!("Skills built into {}.", brand.full_name),
    });
    std::fs::write(
        claude_plugin_dir.join(".claude-plugin").join("plugin.json"),
        format!("{}\n", serde_json::to_string_pretty(&manifest).unwrap()),
    )?;
    let mut skills = Vec::new();
    for t in templates {
        let description = brand.render(&t.description);
        let body = brand.render(&t.body);
        let codex_name = format!("{}-{}", brand.id, t.name);
        let claude_path = claude_plugin_dir
            .join("skills")
            .join(&t.name)
            .join("SKILL.md");
        let codex_path = codex_root.join(&codex_name).join("SKILL.md");
        for p in [&claude_path, &codex_path] {
            std::fs::create_dir_all(p.parent().expect("has a parent"))?;
        }
        std::fs::write(&claude_path, skill_file(&t.name, &description, &body))?;
        std::fs::write(&codex_path, skill_file(&codex_name, &description, &body))?;
        skills.push(Rendered {
            claude_name: format!("{}:{}", brand.id, t.name),
            name: t.name,
            description,
            codex_name,
            claude_path,
            codex_path,
        });
    }
    Ok(RenderedSet {
        claude_plugin_dir,
        codex_root,
        skills,
    })
}

pub struct Catalog {
    state_path: PathBuf,
    rendered: Option<RenderedSet>,
    disabled: Mutex<BTreeSet<String>>,
}

impl Catalog {
    pub fn initialize(home: &Path, brand: &Brand) -> Self {
        let state_path = home.join("skills.json");
        let disabled = std::fs::read_to_string(&state_path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v.get("disabled").and_then(Value::as_array).cloned())
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let rendered = match render(&home.join("skills").join("built-in"), brand) {
            Ok(r) => Some(r),
            Err(e) => {
                tracing::warn!(error = %e, "Failed to write built-in skills");
                None
            }
        };
        Self {
            state_path,
            rendered,
            disabled: Mutex::new(disabled),
        }
    }

    fn skills(&self) -> &[Rendered] {
        self.rendered
            .as_ref()
            .map(|r| r.skills.as_slice())
            .unwrap_or(&[])
    }

    /// `launchPolicy()`, in the shape the Node providers take (`SkillLaunchPolicy`).
    pub fn launch_policy(&self) -> Value {
        let disabled = self.disabled.lock().unwrap();
        let off: Vec<&Rendered> = self
            .skills()
            .iter()
            .filter(|s| disabled.contains(&s.name))
            .collect();
        let any_on = off.len() < self.skills().len();
        let dir = |p: &PathBuf| {
            if any_on {
                json!(p.to_string_lossy())
            } else {
                Value::Null
            }
        };
        json!({
            "claudePluginDir": self.rendered.as_ref().map(|r| dir(&r.claude_plugin_dir)).unwrap_or(Value::Null),
            "codexRoot": self.rendered.as_ref().map(|r| dir(&r.codex_root)).unwrap_or(Value::Null),
            "claudeDisabled": off.iter().map(|s| s.claude_name.clone()).collect::<Vec<_>>(),
            "codexDisabled": off.iter().map(|s| s.codex_name.clone()).collect::<Vec<_>>(),
        })
    }

    fn entry(&self, s: &Rendered) -> Value {
        let enabled = !self.disabled.lock().unwrap().contains(&s.name);
        json!({
            "id": s.name,
            "name": s.name,
            "description": s.description,
            "enabled": enabled,
            "scope": "built_in",
            "locations": [
                { "scope": "built_in", "path": s.claude_path.to_string_lossy(), "providers": ["claude"] },
                { "scope": "built_in", "path": s.codex_path.to_string_lossy(), "providers": ["codex"] },
            ],
        })
    }

    pub fn list(&self) -> Vec<Value> {
        self.skills().iter().map(|s| self.entry(s)).collect()
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<Option<Value>, String> {
        let Some(skill) = self.skills().iter().find(|s| s.name == id) else {
            return Ok(None);
        };
        let state = {
            let mut d = self.disabled.lock().unwrap();
            if enabled {
                d.remove(id);
            } else {
                d.insert(id.to_owned());
            }
            json!({ "disabled": d.iter().collect::<Vec<_>>() })
        };
        write_json_atomic(&self.state_path, &state).map_err(|e| e.to_string())?;
        Ok(Some(self.entry(skill)))
    }

    pub fn read_content(&self, id: &str) -> Option<String> {
        let skill = self.skills().iter().find(|s| s.name == id)?;
        std::fs::read_to_string(&skill.claude_path).ok()
    }

    /// Answers a `daemon.skills.*` request; None when the message is not one.
    pub fn handle(&self, message: &Value) -> Option<Value> {
        let kind = message.get("type")?.as_str()?;
        let request_id = message.get("requestId").cloned().unwrap_or(Value::Null);
        let skill_id = message.get("skillId").and_then(Value::as_str).unwrap_or("");
        let payload = match kind {
            "daemon.skills.list.request" => {
                json!({ "requestId": request_id, "skills": self.list(), "error": null })
            }
            "daemon.skills.set_enabled.request" => {
                let enabled = message
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                match self.set_enabled(skill_id, enabled) {
                    Ok(Some(skill)) => {
                        json!({ "requestId": request_id, "skill": skill, "error": null })
                    }
                    Ok(None) => json!({ "requestId": request_id, "skill": null,
                        "error": format!("Unknown skill: {skill_id}") }),
                    Err(e) => json!({ "requestId": request_id, "skill": null, "error": e }),
                }
            }
            "daemon.skills.get_content.request" => match self.read_content(skill_id) {
                Some(content) => json!({ "requestId": request_id, "skillId": skill_id,
                    "content": content, "error": null }),
                None => json!({ "requestId": request_id, "skillId": skill_id,
                    "content": null, "error": format!("Unknown skill: {skill_id}") }),
            },
            _ => return None,
        };
        Some(json!({ "type": kind.replace(".request", ".response"), "payload": payload }))
    }
}

static CATALOG: OnceLock<Arc<Catalog>> = OnceLock::new();

pub fn install(home: &Path) -> Arc<Catalog> {
    CATALOG
        .get_or_init(|| Arc::new(Catalog::initialize(home, &Brand::current())))
        .clone()
}

pub fn global() -> Option<Arc<Catalog>> {
    CATALOG.get().cloned()
}

/// The launch policy for native launches; None before the catalog is installed.
pub fn launch_policy() -> Option<Value> {
    global().map(|c| c.launch_policy())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brand() -> Brand {
        Brand {
            id: "frogg".into(),
            full_name: "frogg".into(),
            cli_name: "frogg".into(),
            env_prefix: "FROGG".into(),
            docs_url: "https://frogg.app/docs".into(),
        }
    }

    fn tmp() -> PathBuf {
        std::env::temp_dir().join(format!("frogg-skills-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn renders_byte_identical_to_node() {
        let root = tmp();
        render(&root, &brand()).unwrap();
        let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/skills");
        for rel in [
            "claude-plugin/.claude-plugin/plugin.json",
            "claude-plugin/skills/delegate/SKILL.md",
            "claude-plugin/skills/project-config/SKILL.md",
            "claude-plugin/skills/watch-build/SKILL.md",
            "codex/frogg-delegate/SKILL.md",
            "codex/frogg-project-config/SKILL.md",
            "codex/frogg-watch-build/SKILL.md",
        ] {
            assert_eq!(
                std::fs::read_to_string(root.join(rel)).unwrap(),
                std::fs::read_to_string(golden.join(rel)).unwrap(),
                "{rel}"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn catalog_rpcs_and_policy() {
        let home = tmp();
        std::fs::create_dir_all(&home).unwrap();
        let c = Catalog::initialize(&home, &brand());
        let list = c
            .handle(&json!({"type": "daemon.skills.list.request", "requestId": "r"}))
            .unwrap();
        assert_eq!(list["type"], "daemon.skills.list.response");
        assert_eq!(list["payload"]["skills"].as_array().unwrap().len(), 3);
        assert_eq!(c.launch_policy()["claudeDisabled"], json!([]));
        let off = c
            .handle(
                &json!({"type": "daemon.skills.set_enabled.request", "requestId": "r",
            "skillId": "delegate", "enabled": false}),
            )
            .unwrap();
        assert_eq!(off["payload"]["skill"]["enabled"], false);
        let p = c.launch_policy();
        assert_eq!(p["claudeDisabled"], json!(["frogg:delegate"]));
        assert_eq!(p["codexDisabled"], json!(["frogg-delegate"]));
        assert!(p["claudePluginDir"].is_string());
        let state: Value =
            serde_json::from_str(&std::fs::read_to_string(home.join("skills.json")).unwrap())
                .unwrap();
        assert_eq!(state, json!({"disabled": ["delegate"]}));
        c.set_enabled("project-config", false).unwrap();
        c.set_enabled("watch-build", false).unwrap();
        assert!(c.launch_policy()["claudePluginDir"].is_null());
        let unknown = c.handle(&json!({"type": "daemon.skills.get_content.request", "requestId": "r", "skillId": "x"})).unwrap();
        assert_eq!(unknown["payload"]["error"], "Unknown skill: x");
        let content = c.handle(&json!({"type": "daemon.skills.get_content.request", "requestId": "r", "skillId": "delegate"})).unwrap();
        assert!(content["payload"]["content"]
            .as_str()
            .unwrap()
            .starts_with("---\nname: delegate"));
        // Survives a restart.
        let again = Catalog::initialize(&home, &brand());
        assert_eq!(
            again.launch_policy()["claudeDisabled"],
            json!([
                "frogg:delegate",
                "frogg:project-config",
                "frogg:watch-build"
            ])
        );
        let _ = std::fs::remove_dir_all(home);
    }
}
