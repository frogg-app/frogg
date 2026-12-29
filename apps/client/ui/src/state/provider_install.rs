//! Installing a provider's CLI on the host before signing in: what to run, and whether the
//! host can run it itself (`provider.update.install`) or the user copies the command.
//!
//! The daemon's `provider.update.check` entry is the source of truth (`updatable`,
//! `installCommand`); the recipes here are the fallback for daemons that predate
//! `installCommand` or don't describe the provider at all.

use serde_json::Value;

use crate::state::config::s;

/// How a provider's CLI gets onto a host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallRecipe {
    /// A global npm package.
    Npm(&'static str),
    /// The vendor's installer script: `unix` runs under `sh`, `windows` under PowerShell.
    Shell {
        unix: &'static str,
        windows: Option<&'static str>,
    },
}

pub struct ProviderRecipe {
    pub id: &'static str,
    pub recipe: InstallRecipe,
    pub docs: &'static str,
}

/// Every built-in and catalog provider the app offers to install.
pub const RECIPES: &[ProviderRecipe] = &[
    ProviderRecipe {
        id: "claude",
        recipe: InstallRecipe::Npm("@anthropic-ai/claude-code"),
        docs: "https://docs.claude.com/en/docs/claude-code/setup",
    },
    ProviderRecipe {
        id: "codex",
        recipe: InstallRecipe::Npm("@openai/codex"),
        docs: "https://github.com/openai/codex",
    },
    ProviderRecipe {
        id: "copilot",
        recipe: InstallRecipe::Npm("@github/copilot"),
        docs: "https://github.com/github/copilot-cli",
    },
    ProviderRecipe {
        id: "opencode",
        recipe: InstallRecipe::Npm("opencode-ai"),
        docs: "https://opencode.ai/docs",
    },
    ProviderRecipe {
        id: "cursor",
        recipe: InstallRecipe::Shell {
            unix: "curl -fsSL https://cursor.com/install | bash",
            windows: None,
        },
        docs: "https://cursor.com/docs/cli/overview",
    },
    ProviderRecipe {
        id: "pi",
        recipe: InstallRecipe::Npm("@earendil-works/pi-coding-agent"),
        docs: "https://www.npmjs.com/package/@earendil-works/pi-coding-agent",
    },
    ProviderRecipe {
        id: "omp",
        recipe: InstallRecipe::Shell {
            unix: "bun install -g @oh-my-pi/pi-coding-agent",
            windows: Some("bun install -g @oh-my-pi/pi-coding-agent"),
        },
        docs: "https://www.npmjs.com/package/@oh-my-pi/pi-coding-agent",
    },
    ProviderRecipe {
        id: "antigravity",
        recipe: InstallRecipe::Shell {
            unix: "curl -fsSL https://antigravity.google/cli/install.sh | bash",
            windows: None,
        },
        docs: "https://antigravity.google/docs/cli",
    },
    ProviderRecipe {
        id: "hermes",
        recipe: InstallRecipe::Shell {
            unix: "curl -fsSL https://hermesagent.com/install.sh | bash",
            windows: Some("iex (irm https://hermesagent.com/install.ps1)"),
        },
        docs: "https://hermesagent.com/docs/getting-started/installation",
    },
];

pub fn recipe(provider: &str) -> Option<&'static ProviderRecipe> {
    RECIPES.iter().find(|r| r.id == provider)
}

/// The command a user runs on the host by hand.
pub fn recipe_command(r: InstallRecipe, windows: bool) -> String {
    match r {
        InstallRecipe::Npm(pkg) => format!("npm install -g {pkg}@latest"),
        InstallRecipe::Shell { unix, windows: w } => match (windows, w) {
            (true, Some(w)) => w.to_owned(),
            _ => unix.to_owned(),
        },
    }
}

/// What the install step does for one provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallPlan {
    /// The CLI is on the host: go straight to sign-in.
    Ready,
    /// The host can install it: one Install button. `command` is shown for copying too.
    Auto { command: Option<String> },
    /// Only the user can install it: the exact command with Copy, and the docs.
    Manual {
        command: Option<String>,
        docs: Option<String>,
    },
}

fn str_field(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .filter(|x| !x.is_empty())
        .map(str::to_owned)
}

/// Decide from the host's `provider.update.check` entry (None when the daemon doesn't list the
/// provider) and the app's recipe for it.
pub fn plan_install(provider: &str, entry: Option<&Value>) -> InstallPlan {
    let r = recipe(provider);
    let fallback = r.map(|r| recipe_command(r.recipe, false));
    let docs = r.map(|r| r.docs.to_owned());
    let Some(e) = entry else {
        // Nothing to check against: the user installs it if it's missing.
        return InstallPlan::Manual {
            command: fallback,
            docs,
        };
    };
    if s(e, "status") != "not-installed" {
        return InstallPlan::Ready;
    }
    let command = str_field(e, "installCommand").or(fallback);
    if e.get("updatable").and_then(Value::as_bool) == Some(true) {
        InstallPlan::Auto { command }
    } else {
        InstallPlan::Manual {
            command,
            docs: str_field(e, "manualInstallUrl").or(docs),
        }
    }
}

/// The provider's entry in a `provider.update.check` response.
pub fn find_entry<'a>(check: &'a Value, provider: &str) -> Option<&'a Value> {
    check
        .get("entries")?
        .as_array()?
        .iter()
        .find(|e| s(e, "provider") == provider)
}

/// A `provider.update.install` response: `Ok` once the CLI is on the host, else the error.
pub fn install_outcome(res: &Value) -> Result<(), String> {
    if let Some(e) = str_field(res, "error") {
        return Err(e);
    }
    if res.get("installedVersion").is_some_and(Value::is_null)
        && res.get("updated") == Some(&Value::Bool(false))
    {
        return Err("The installer finished but the CLI still isn't on the host.".to_owned());
    }
    Ok(())
}

/// "12s", "1m 05s": how long the install has been running.
pub fn elapsed(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::settings::pages::agents::PROVIDER_CATALOG;
    use serde_json::json;

    #[test]
    fn every_catalog_and_builtin_provider_has_a_recipe() {
        for p in PROVIDER_CATALOG {
            assert!(recipe(p.id).is_some(), "{} has no install recipe", p.id);
        }
        for id in [
            "claude", "codex", "copilot", "cursor", "opencode", "pi", "omp",
        ] {
            assert!(recipe(id).is_some(), "{id}");
        }
    }

    #[test]
    fn commands_per_recipe_and_os() {
        assert_eq!(
            recipe_command(InstallRecipe::Npm("@openai/codex"), false),
            "npm install -g @openai/codex@latest"
        );
        let h = recipe("hermes").unwrap().recipe;
        assert!(
            recipe_command(h, false).starts_with("curl -fsSL https://hermesagent.com/install.sh")
        );
        assert!(recipe_command(h, true).contains("install.ps1"));
        let unix_only = InstallRecipe::Shell {
            unix: "sh-it",
            windows: None,
        };
        assert_eq!(recipe_command(unix_only, true), "sh-it");
    }

    #[test]
    fn installed_cli_goes_straight_to_sign_in() {
        for st in ["up-to-date", "update-available", "unmanaged", "unknown"] {
            let e = json!({ "provider": "codex", "status": st, "updatable": true });
            assert_eq!(plan_install("codex", Some(&e)), InstallPlan::Ready, "{st}");
        }
    }

    #[test]
    fn missing_updatable_cli_offers_one_tap_install_with_the_hosts_command() {
        let e =
            json!({ "status": "not-installed", "updatable": true, "installCommand": "host-cmd" });
        assert_eq!(
            plan_install("hermes", Some(&e)),
            InstallPlan::Auto {
                command: Some("host-cmd".into())
            }
        );
        // An older daemon without installCommand: the app's recipe.
        let old = json!({ "status": "not-installed", "updatable": true });
        assert_eq!(
            plan_install("opencode", Some(&old)),
            InstallPlan::Auto {
                command: Some("npm install -g opencode-ai@latest".into())
            }
        );
    }

    #[test]
    fn falls_back_to_copy_command_when_the_host_cannot_install() {
        let e = json!({ "status": "not-installed", "updatable": false, "manualInstallUrl": "https://x" });
        assert_eq!(
            plan_install("hermes", Some(&e)),
            InstallPlan::Manual {
                command: Some(recipe_command(recipe("hermes").unwrap().recipe, false)),
                docs: Some("https://x".into()),
            }
        );
        // The daemon doesn't know the provider at all.
        match plan_install("hermes", None) {
            InstallPlan::Manual { command, docs } => {
                assert!(command.unwrap().contains("hermesagent.com"));
                assert!(docs.unwrap().contains("hermesagent.com"));
            }
            p => panic!("{p:?}"),
        }
        assert_eq!(
            plan_install("mystery", None),
            InstallPlan::Manual {
                command: None,
                docs: None
            }
        );
    }

    #[test]
    fn finds_entry_and_reads_install_outcome() {
        let check = json!({ "entries": [{ "provider": "a" }, { "provider": "b", "status": "x" }] });
        assert_eq!(find_entry(&check, "b").unwrap()["status"], "x");
        assert!(find_entry(&check, "c").is_none());
        assert_eq!(
            install_outcome(&json!({ "error": null, "updated": true, "installedVersion": "1" })),
            Ok(())
        );
        assert_eq!(
            install_outcome(&json!({ "error": "EACCES" })),
            Err("EACCES".into())
        );
        assert!(install_outcome(
            &json!({ "error": null, "updated": false, "installedVersion": null })
        )
        .is_err());
    }

    #[test]
    fn elapsed_reads_naturally() {
        assert_eq!(elapsed(7), "7s");
        assert_eq!(elapsed(65), "1m 05s");
    }
}
