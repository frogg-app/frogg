//! Who may offer CI jobs. A provider (a plugin for some CI system) registers with a name and a key of
//! its own; a person allows it once. Kept on disk with a hash of the key.
use super::{store::plain, *};
use compute_worker::builds::hex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

/// Waiting for an answer at once, so nothing can flood the owner.
const MAX_WAITING: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Waiting,
    Allowed,
    Blocked,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub name: String,
    key_hash: String,
    pub state: State,
}

pub struct Providers {
    file: PathBuf,
    all: Mutex<BTreeMap<String, Provider>>,
}

fn hash(key: &str) -> String {
    hex(&Sha256::digest(key.as_bytes()))
}

pub fn is_id(id: &str) -> bool {
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-.".contains(&b);
    (1..=40).contains(&id.len()) && id.bytes().all(ok) && !id.starts_with(['-', '.'])
}

impl Providers {
    pub fn open(dir: &std::path::Path) -> Self {
        let file = dir.join("providers.json");
        let text = fs::read(&file).unwrap_or_default();
        Self {
            file,
            all: Mutex::new(serde_json::from_slice(&text).unwrap_or_default()),
        }
    }

    pub fn list(&self) -> BTreeMap<String, Provider> {
        self.all.lock().unwrap().clone()
    }

    /// Those waiting aren't kept.
    fn save(&self, all: &BTreeMap<String, Provider>) -> io::Result<()> {
        let mut keep = all.clone();
        keep.retain(|_, p| p.state != State::Waiting);
        let tmp = self.file.with_extension("json.tmp");
        keys::write_private(&tmp, &serde_json::to_vec_pretty(&keep)?)?;
        fs::rename(tmp, &self.file)
    }

    pub fn register(&self, id: &str, name: &str, key: &str) -> Result<State, &'static str> {
        let name = plain(name);
        if !is_id(id) || name.is_empty() || !(32..=128).contains(&key.len()) {
            return Err("unusable id, name or key");
        }
        let mut all = self.all.lock().unwrap();
        if let Some(p) = all.get(id) {
            if p.key_hash != hash(key) {
                return Err("another provider has this id; remove it in Frogg first");
            }
            // The name stays as the person saw it.
            return Ok(p.state);
        }
        let waiting = all.values().filter(|p| p.state == State::Waiting).count();
        if waiting >= MAX_WAITING {
            return Err("too many providers are waiting for an answer");
        }
        let p = Provider {
            name,
            key_hash: hash(key),
            state: State::Waiting,
        };
        all.insert(id.into(), p);
        Ok(State::Waiting)
    }

    /// Whose key this is.
    pub fn owner(&self, key: &str) -> Option<(String, Provider)> {
        let h = hash(key);
        let all = self.all.lock().unwrap();
        let found = all.iter().find(|(_, p)| p.key_hash == h);
        found.map(|(id, p)| (id.clone(), p.clone()))
    }

    pub fn allowed(&self, id: &str) -> bool {
        let all = self.all.lock().unwrap();
        all.get(id).is_some_and(|p| p.state == State::Allowed)
    }

    /// Only a person's answer comes here. `None` forgets it.
    pub fn answer(&self, id: &str, state: Option<State>) -> io::Result<()> {
        let mut all = self.all.lock().unwrap();
        let gone = || io::Error::other("That provider is no longer there.");
        match state {
            Some(s) => all.get_mut(id).ok_or_else(gone)?.state = s,
            None => drop(all.remove(id).ok_or_else(gone)?),
        }
        self.save(&all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_decides_once_and_a_name_cannot_be_taken_over() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = ("a".repeat(32), "b".repeat(32));
        let p = Providers::open(d.path());
        assert_eq!(p.register("ci.x", "CI <X>", &a), Ok(State::Waiting));
        assert!(!p.allowed("ci.x"));
        assert!(p.register("ci.x", "CI X", &b).is_err());
        assert!(p.register("../x", "X", &a).is_err() && p.register("y", "Y", "short").is_err());
        p.answer("ci.x", Some(State::Allowed)).unwrap();
        // Also after a restart, without the key on disk.
        let p = Providers::open(d.path());
        assert_eq!(p.register("ci.x", "Other", &a), Ok(State::Allowed));
        assert_eq!(p.owner(&a).unwrap().1.name, "CI X");
        assert!(p.owner(&b).is_none() && p.allowed("ci.x"));
        assert!(!fs::read_to_string(d.path().join("providers.json"))
            .unwrap()
            .contains(&a));
        p.answer("ci.x", None).unwrap();
        assert!(p.owner(&a).is_none() && p.answer("ci.x", Some(State::Allowed)).is_err());
        for i in 0..MAX_WAITING {
            p.register(&format!("w{i}"), "W", &format!("{i}").repeat(32))
                .unwrap();
        }
        assert!(p.register("w99", "W", &"z".repeat(32)).is_err());
    }
}
