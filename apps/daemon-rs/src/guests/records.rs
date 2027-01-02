//! `$FROGG_HOME/guests/guests.json`: the sandboxes this daemon has. Owner-only, and without a
//! password or key in it: the password is a hash, and an account is its id.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Login {
    /// An API key or local server, through the gateway.
    Gateway,
    /// The owner's sign-in, copied in when the sandbox was made.
    Copied,
    /// The guest signs in inside.
    Guest,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    pub provider: String,
    pub account: String,
    pub models: Vec<String>,
    /// None for models without effort levels.
    #[serde(default)]
    pub max_effort: Option<String>,
    pub login: Login,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub id: String,
    pub username: String,
    pub password_hash: String,
    pub project_name: String,
    /// Where the project is inside.
    pub project_inside: String,
    pub grants: Vec<Grant>,
    pub spend_limit_usd: Option<f64>,
    pub spent_usd: f64,
    /// What requests now on their way can cost at most. Left over when the daemon crashed, it is
    /// counted as spent: nobody knows what they cost.
    #[serde(default)]
    pub held_usd: f64,
    pub tunnel: bool,
    pub created_at: String,
    /// Whether it runs whenever the daemon does.
    pub wanted: bool,
    /// The page's port, kept so the address stays the same.
    #[serde(default)]
    pub port: Option<u16>,
    /// The fixed address, on the owner's own domain.
    #[serde(default)]
    pub address: Option<String>,
}

impl Record {
    /// As clients see it, without what `manager.rs` adds about how it runs.
    pub fn to_wire(&self) -> Value {
        let grants: Vec<Value> = self
            .grants
            .iter()
            .map(|g| {
                let mut out = json!({ "provider": g.provider, "account": g.account,
                    "models": g.models, "enforced": g.login == Login::Gateway });
                if let Some(max) = &g.max_effort {
                    out["maxEffort"] = json!(max);
                }
                out
            })
            .collect();
        let mut out = json!({
            "id": self.id, "username": self.username, "projectName": self.project_name,
            "grants": grants, "spentUsd": self.spent_usd, "createdAt": self.created_at,
        });
        out["public"] = json!(self.tunnel);
        if let Some(address) = &self.address {
            out["address"] = json!(address);
        }
        if let Some(limit) = self.spend_limit_usd {
            out["spendLimitUsd"] = json!(limit);
        }
        out
    }
}

pub struct Records {
    root: PathBuf,
    all: Mutex<Vec<Record>>,
}

impl Records {
    /// An unreadable file is an error: carrying on would forget sandboxes that still hold copies
    /// of sign-ins.
    pub fn open(home: &Path) -> Result<Self, String> {
        let root = home.join("guests");
        let file = root.join("guests.json");
        let mut all: Vec<Record> = match std::fs::read(&file) {
            Ok(text) => serde_json::from_slice(&text)
                .map_err(|e| format!("{} cannot be read: line {}", file.display(), e.line()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(format!("{} cannot be read: {e}", file.display())),
        };
        for record in &mut all {
            record.spent_usd += std::mem::take(&mut record.held_usd);
        }
        Ok(Self {
            root,
            all: Mutex::new(all),
        })
    }

    pub fn dir(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Record>> {
        self.all.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn all(&self) -> Vec<Record> {
        self.lock().clone()
    }

    pub fn get(&self, id: &str) -> Option<Record> {
        self.lock().iter().find(|r| r.id == id).cloned()
    }

    /// Changes the list and writes it; on a failed write the list stays as it was.
    fn change<R>(&self, f: impl FnOnce(&mut Vec<Record>) -> R) -> Result<R, String> {
        let mut all = self.lock();
        let mut next = all.clone();
        let result = f(&mut next);
        if next != *all {
            private_dir(&self.root)?;
            let text = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
            crate::store::atomic::write_private_atomic(&self.root.join("guests.json"), &text)
                .map_err(|e| format!("The sandbox list could not be saved: {e}"))?;
            *all = next;
        }
        Ok(result)
    }

    pub fn add(&self, record: Record) -> Result<(), String> {
        self.change(|all| all.push(record))
    }

    pub fn update(&self, id: &str, f: impl FnOnce(&mut Record)) -> Result<(), String> {
        self.change(|all| {
            if let Some(record) = all.iter_mut().find(|r| r.id == id) {
                f(record);
            }
        })
    }

    pub fn remove(&self, id: &str) -> Result<(), String> {
        self.change(|all| all.retain(|r| r.id != id))
    }
}

/// Makes a folder only this user can open.
pub fn private_dir(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let made = std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .and_then(|()| std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)));
    made.map_err(|e| format!("A folder for the sandbox could not be made: {e}"))
}
