//! This device's profile on the active host (user-profiles phase 2): the `profile.get` answer,
//! fetched on connect and again on every `profile.changed` push. The chat reads `userId` from
//! it to put my verified messages from other devices and sources on my side.

use std::cell::Cell;

use frogg_client_core::{DaemonClient, Event};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

use super::config::ns;
use super::connection::Conn;
use super::AppState;

/// The last `profile.get` / `profile.update` answer for the active host.
#[derive(Clone, Copy)]
pub struct Profile {
    pub data: RwSignal<Option<Value>>,
    /// Why the last read failed; None once one succeeds or the host changes.
    pub error: RwSignal<Option<String>>,
    /// Bumped on host switch so a late answer for the previous host is dropped.
    epoch: StoredValue<u64>,
}

thread_local! {
    static STORE: Cell<Option<Profile>> = const { Cell::new(None) };
}

/// The store, built on first use.
pub fn get() -> Profile {
    STORE.with(|s| {
        s.get().unwrap_or_else(|| {
            // A root of its own, kept forever: the first caller is an effect, which disposes
            // whatever it created when it re-runs.
            let owner = crate::state::app_root();
            let p = owner.with(|| Profile {
                data: RwSignal::new(None),
                error: RwSignal::new(None),
                epoch: StoredValue::new(0),
            });
            std::mem::forget(owner);
            s.set(Some(p));
            p
        })
    })
}

/// `userId` out of a profile answer; None while the device is unassigned.
pub fn user_id_of(data: &Value) -> Option<String> {
    data.get("userId")
        .and_then(Value::as_str)
        .filter(|u| !u.is_empty())
        .map(str::to_owned)
}

/// My user id on the active host (reactive).
pub fn my_user_id() -> Option<String> {
    get().data.with(|d| d.as_ref().and_then(user_id_of))
}

impl Profile {
    /// Re-reads `profile.get` from the active host.
    pub fn refresh(&self) {
        let Ok(c) = super::config::need() else { return };
        self.fetch(c);
    }

    fn fetch(&self, c: DaemonClient) {
        if !c.has_feature("userProfilesV2") {
            self.data.set(None);
            return;
        }
        let this = *self;
        let epoch = self.epoch.get_value();
        spawn_local(async move {
            let res = ns(&c, "profile.get.request", json!({})).await;
            if this.epoch.get_value() != epoch {
                return;
            }
            match res {
                Ok(v) => this.set(v),
                Err(e) => this.error.set(Some(e)),
            }
        });
    }

    /// Takes a `profile.update` answer (same shape as `profile.get`).
    pub fn set(&self, v: Value) {
        self.error.set(None);
        self.data.set(Some(v));
    }
}

/// Fetches the profile on connect and on `profile.changed`. Call once from the app root.
pub fn install(app: AppState) {
    let store = get();
    let sub = StoredValue::new_local(None::<(DaemonClient, u64)>);
    Effect::new(move |_| {
        if let Some((c, id)) = sub.try_update_value(Option::take).flatten() {
            c.unsubscribe(id);
        }
        let _ = app.hosts.active_id.get();
        store.epoch.update_value(|e| *e += 1);
        store.error.set(None);
        if app.conn.active_link().conn != Conn::Online {
            return;
        }
        let Some(c) = app.conn.client() else {
            store.data.set(None);
            return;
        };
        store.fetch(c.clone());
        let id = c.subscribe(move |e| {
            let Event::Session(f) = e else { return };
            if f.kind == "profile.changed" {
                store.refresh();
            }
        });
        sub.set_value(Some((c.clone(), id)));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The app root's effect builds the store first; its re-run must not dispose the signals.
    #[test]
    fn store_outlives_its_first_caller() {
        let _root = Owner::new();
        let effect = Owner::new();
        effect.with(|| {
            get();
        });
        effect.cleanup();
        assert!(get().data.try_get_untracked().is_some());
    }

    #[test]
    fn reads_user_id() {
        assert_eq!(
            user_id_of(&json!({ "userId": "u_ada" })).as_deref(),
            Some("u_ada")
        );
        assert_eq!(user_id_of(&json!({ "userId": null })), None);
        assert_eq!(user_id_of(&json!({ "userId": "" })), None);
    }
}
