//! Port of `plugins/settings-store.ts`: `<dataDir>/settings.json`, a JSON object of plugin
//! settings. Null values delete keys; writes are atomic and serialized; listeners hear each
//! changed key after the write lands.

use crate::store::atomic::write_json_atomic;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Listener = Arc<dyn Fn(&str) + Send + Sync>;

pub struct SettingsFile {
    pub file: PathBuf,
    cache: Mutex<Option<Map<String, Value>>>,
    listeners: Mutex<Vec<(u64, Listener)>>,
    next_id: std::sync::atomic::AtomicU64,
}

impl SettingsFile {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            file: data_dir.join("settings.json"),
            cache: Mutex::new(None),
            listeners: Mutex::new(Vec::new()),
            next_id: Default::default(),
        }
    }

    fn load(&self, cache: &mut Option<Map<String, Value>>) -> Map<String, Value> {
        if cache.is_none() {
            let parsed = std::fs::read_to_string(&self.file)
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok());
            *cache = Some(match parsed {
                Some(Value::Object(m)) => m,
                _ => Map::new(),
            });
        }
        cache.clone().unwrap_or_default()
    }

    pub fn all(&self) -> Map<String, Value> {
        let mut c = self.cache.lock().unwrap();
        self.load(&mut c)
    }

    pub fn get(&self, key: &str) -> Option<Value> {
        self.all().remove(key)
    }

    pub fn set_many(&self, values: &Map<String, Value>) -> std::io::Result<()> {
        {
            // The lock spans the write, serializing writers like the TS promise chain.
            let mut c = self.cache.lock().unwrap();
            let mut current = self.load(&mut c);
            for (k, v) in values {
                if v.is_null() {
                    current.remove(k);
                } else {
                    current.insert(k.clone(), v.clone());
                }
            }
            *c = Some(current.clone());
            write_json_atomic(&self.file, &Value::Object(current))?;
        }
        let listeners: Vec<Listener> = self
            .listeners
            .lock()
            .unwrap()
            .iter()
            .map(|(_, l)| l.clone())
            .collect();
        for key in values.keys() {
            for l in &listeners {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| l(key)));
            }
        }
        Ok(())
    }

    /// Returns an id for `off`.
    pub fn on_change(&self, l: impl Fn(&str) + Send + Sync + 'static) -> u64 {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.listeners.lock().unwrap().push((id, Arc::new(l)));
        id
    }

    pub fn off(&self, id: u64) {
        self.listeners.lock().unwrap().retain(|(i, _)| *i != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn set_get_delete_and_notify() {
        let dir = std::env::temp_dir().join(format!("frogg-pset-{}", uuid::Uuid::new_v4()));
        let s = SettingsFile::new(&dir);
        assert!(s.all().is_empty());
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        let id = s.on_change(move |k| {
            assert!(k == "a" || k == "b");
            h.fetch_add(1, Ordering::SeqCst);
        });
        let v = json!({"a": 1, "b": {"x": true}});
        s.set_many(v.as_object().unwrap()).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        // A fresh reader sees the persisted file.
        let fresh = SettingsFile::new(&dir);
        assert_eq!(fresh.get("b"), Some(json!({"x": true})));
        s.off(id);
        s.set_many(json!({"a": null}).as_object().unwrap()).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(SettingsFile::new(&dir).get("a"), None);
        std::fs::write(&s.file, "[1]").unwrap();
        assert!(SettingsFile::new(&dir).all().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
