//! Background grace for host connections (ui/src/state/background.rs). On Android the Kotlin
//! `KeepAlivePlugin` runs a foreground service while the app is in the background and the UI says
//! a connection is worth keeping; elsewhere `background_keepalive` is a no-op (iOS gets no native
//! help: the page's own resume path redials). With agent notifications on (`persistent`) the
//! Android service runs whenever `hosts` > 0, foreground or not, with no time limit.

#[cfg(target_os = "android")]
mod android {
    use serde::Serialize;
    use tauri::plugin::{Builder as PluginBuilder, PluginHandle, TauriPlugin};
    use tauri::{Manager, Runtime};

    pub struct KeepAlive<R: Runtime>(pub PluginHandle<R>);

    #[derive(Serialize)]
    pub struct WantedArgs {
        pub enabled: bool,
        pub persistent: bool,
        pub hosts: u32,
    }

    pub fn plugin<R: Runtime>() -> TauriPlugin<R> {
        PluginBuilder::new("frogg-keepalive")
            .setup(|app, api| {
                let handle = api.register_android_plugin("app.frogg.next", "KeepAlivePlugin")?;
                app.manage(KeepAlive(handle));
                Ok(())
            })
            .build()
    }
}

#[cfg(target_os = "android")]
pub use android::plugin;

/// Whether leaving the app should keep the process (and so the host sockets) alive.
#[tauri::command]
pub fn background_keepalive<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    enabled: bool,
    persistent: Option<bool>,
    hosts: Option<u32>,
) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        use tauri::Manager;
        let native = &app.state::<android::KeepAlive<R>>().0;
        native
            .run_mobile_plugin::<()>(
                "setWanted",
                android::WantedArgs {
                    enabled,
                    persistent: persistent.unwrap_or(false),
                    hosts: hosts.unwrap_or(0),
                },
            )
            .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (app, enabled, persistent, hosts);
        Ok(())
    }
}
