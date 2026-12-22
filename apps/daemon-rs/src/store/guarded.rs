//! Reads of the JSON files a daemon must not guess about: `config.json` and
//! `principals.json`. A missing file is a normal state. A file that exists but cannot be
//! read, parsed or recognised is damaged: readers go on with the last good copy, when this
//! process saw one, and nothing may write over the file until it is repaired. Node throws
//! in the same places (`persisted-config.ts`, `claim-store.ts`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::Value;

#[derive(Debug, Clone)]
pub enum Loaded {
    Missing,
    Good(Arc<Value>),
    Damaged {
        /// Names the file and what is wrong with it.
        error: String,
        last_good: Option<Arc<Value>>,
    },
}

impl Loaded {
    /// What readers go by: the file, or its last good copy.
    pub fn usable(self) -> Option<Arc<Value>> {
        match self {
            Loaded::Missing => None,
            Loaded::Good(value) => Some(value),
            Loaded::Damaged { last_good, .. } => last_good,
        }
    }

    /// Damaged, and this process never saw it whole: its content is unknown.
    pub fn is_unknown(&self) -> bool {
        matches!(
            self,
            Loaded::Damaged {
                last_good: None,
                ..
            }
        )
    }

    /// The content a change starts from: None when there is no file yet, Err when it is
    /// damaged and must not be written over.
    pub fn for_write(self) -> Result<Option<Arc<Value>>, String> {
        match self {
            Loaded::Missing => Ok(None),
            Loaded::Good(value) => Ok(Some(value)),
            Loaded::Damaged { error, .. } => Err(error),
        }
    }
}

#[derive(Default)]
struct Entry {
    /// The bytes last looked at, so an unchanged file is not parsed (or logged) again.
    raw: Option<Vec<u8>>,
    error: Option<String>,
    last_good: Option<Arc<Value>>,
}

fn entries() -> std::sync::MutexGuard<'static, HashMap<PathBuf, Entry>> {
    static ENTRIES: OnceLock<Mutex<HashMap<PathBuf, Entry>>> = OnceLock::new();
    ENTRIES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Reads `path`; `check` says whether the parsed JSON has the shape the file must have.
pub fn read(path: &Path, check: impl FnOnce(&Value) -> Result<(), String>) -> Loaded {
    let mut entries = entries();
    let raw = match std::fs::read(path) {
        Ok(raw) => Ok(raw),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            entries.remove(path);
            return Loaded::Missing;
        }
        Err(e) => Err(format!("Could not read {}: {e}", path.display())),
    };
    let entry = entries.entry(path.to_path_buf()).or_default();
    let error = match raw {
        Err(error) => {
            entry.raw = None;
            Some(error)
        }
        Ok(raw) if entry.raw.as_ref() == Some(&raw) => entry.error.clone(),
        Ok(raw) => {
            let parsed = serde_json::from_slice::<Value>(&raw)
                .map_err(|e| format!("Invalid JSON in {}: {e}", path.display()))
                .and_then(|value| match check(&value) {
                    Ok(()) => Ok(value),
                    Err(e) => Err(format!("Invalid content in {}: {e}", path.display())),
                });
            entry.raw = Some(raw);
            match parsed {
                Ok(value) => {
                    entry.last_good = Some(Arc::new(value));
                    None
                }
                Err(error) => Some(error),
            }
        }
    };
    if error != entry.error {
        match &error {
            Some(error) => tracing::error!(
                last_good_copy = entry.last_good.is_some(),
                "{error}. The file is left as it is until it is repaired"
            ),
            None => tracing::info!(path = %path.display(), "the file is readable again"),
        }
        entry.error = error.clone();
    }
    match (error, entry.last_good.clone()) {
        (Some(error), last_good) => Loaded::Damaged { error, last_good },
        (None, Some(value)) => Loaded::Good(value),
        (None, None) => Loaded::Missing,
    }
}

/// Notes what this process just wrote, so a file damaged later falls back to that and not
/// to an older copy (which could bring back a revoked device).
pub fn wrote(path: &Path, value: &Value) {
    entries().insert(
        path.to_path_buf(),
        Entry {
            last_good: Some(Arc::new(value.clone())),
            ..Entry::default()
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn check(value: &Value) -> Result<(), String> {
        value["n"].as_i64().map(|_| ()).ok_or("no n".into())
    }

    #[test]
    fn damage_keeps_the_last_good_copy_and_refuses_writes_until_repaired() {
        let dir = std::env::temp_dir().join(format!("frogg-guarded-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("f.json");
        assert!(matches!(read(&path, check), Loaded::Missing));
        assert_eq!(read(&path, check).for_write(), Ok(None));

        // Damaged before a good copy was ever seen.
        for bad in ["", "{", "[]", "{}", r#"{"n":"x"}"#] {
            std::fs::write(&path, bad).unwrap();
            assert!(read(&path, check).is_unknown(), "{bad}");
            assert!(read(&path, check).for_write().is_err(), "{bad}");
        }

        std::fs::write(&path, r#"{"n":1}"#).unwrap();
        assert_eq!(
            *read(&path, check).for_write().unwrap().unwrap(),
            json!({"n":1})
        );

        std::fs::write(&path, r#"{"n":1,}"#).unwrap();
        let damaged = read(&path, check);
        assert!(!damaged.is_unknown());
        assert!(damaged.clone().for_write().is_err());
        assert_eq!(*damaged.usable().unwrap(), json!({"n":1}));

        // A write by this process replaces the copy readers fall back to.
        std::fs::write(&path, r#"{"n":2}"#).unwrap();
        wrote(&path, &json!({"n":2}));
        std::fs::write(&path, "{").unwrap();
        assert_eq!(*read(&path, check).usable().unwrap(), json!({"n":2}));

        // Deleting the file clears it.
        std::fs::remove_file(&path).unwrap();
        assert!(read(&path, check).usable().is_none());
        std::fs::write(&path, "{").unwrap();
        assert!(read(&path, check).is_unknown());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
