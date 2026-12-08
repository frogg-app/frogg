//! Push device token (`push_device_token`). Android with the `fcm` feature asks the Kotlin
//! `PushPlugin` for the Firebase Messaging token; the plugin is the real one only when the
//! Android project has `app/google-services.json` (else a stub that answers null), so builds
//! without Firebase credentials still work. Everywhere else the command returns None.
//!
//! TODO(iOS): APNs registration needs the Push Notifications capability and an
//! `UIApplication.registerForRemoteNotifications` hook handing the token over; until then iOS
//! returns None.

#[cfg(all(target_os = "android", feature = "fcm"))]
mod android {
    use serde::Deserialize;
    use tauri::plugin::{Builder as PluginBuilder, PluginHandle, TauriPlugin};
    use tauri::{Manager, Runtime};

    pub struct Push<R: Runtime>(pub PluginHandle<R>);

    #[derive(Deserialize)]
    pub struct TokenResult {
        pub token: Option<String>,
    }

    pub fn plugin<R: Runtime>() -> TauriPlugin<R> {
        PluginBuilder::new("frogg-push")
            .setup(|app, api| {
                let handle = api.register_android_plugin("app.frogg.next", "PushPlugin")?;
                app.manage(Push(handle));
                Ok(())
            })
            .build()
    }
}

#[cfg(all(target_os = "android", feature = "fcm"))]
pub use android::plugin;

/// This device's push token, or None when push isn't available on this build/platform.
#[tauri::command]
pub async fn push_device_token<R: tauri::Runtime>(app: tauri::AppHandle<R>) -> Option<String> {
    #[cfg(all(target_os = "android", feature = "fcm"))]
    {
        use tauri::Manager;
        let native = &app.state::<android::Push<R>>().0;
        return native
            .run_mobile_plugin::<android::TokenResult>("token", ())
            .ok()
            .and_then(|r| r.token)
            .filter(|t| !t.is_empty());
    }
    #[allow(unreachable_code)]
    {
        let _ = app;
        None
    }
}
