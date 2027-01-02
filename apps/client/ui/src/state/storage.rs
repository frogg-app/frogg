//! Persistent key/value storage: `localStorage` on every target (the Tauri WebView persists it).
//! A theme preview (`state::preview`) keeps its values in memory instead: it runs on the app's own
//! origin and must neither read nor change what the app saved.

use std::cell::RefCell;
use std::collections::HashMap;

use serde::{de::DeserializeOwned, Serialize};

fn local() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

thread_local! {
    static MEMORY: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

pub fn get(key: &str) -> Option<String> {
    if super::preview::on() {
        return MEMORY.with(|m| m.borrow().get(key).cloned());
    }
    local()?.get_item(key).ok().flatten()
}

pub fn set(key: &str, value: &str) {
    if super::preview::on() {
        MEMORY.with(|m| m.borrow_mut().insert(key.to_owned(), value.to_owned()));
        return;
    }
    if let Some(s) = local() {
        // Storage full or blocked: the value just doesn't persist.
        let _ = s.set_item(key, value);
    }
}

pub fn remove(key: &str) {
    if super::preview::on() {
        MEMORY.with(|m| m.borrow_mut().remove(key));
        return;
    }
    if let Some(s) = local() {
        let _ = s.remove_item(key);
    }
}

/// A JSON value; `None` when missing or corrupt.
pub fn get_json<T: DeserializeOwned>(key: &str) -> Option<T> {
    serde_json::from_str(&get(key)?).ok()
}

pub fn set_json<T: Serialize>(key: &str, value: &T) {
    if let Ok(text) = serde_json::to_string(value) {
        set(key, &text);
    }
}
