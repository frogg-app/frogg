package app.frogg.next

import android.app.Activity
import app.tauri.annotation.Command
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

/** Stub used when Firebase isn't configured (no app/google-services.json): no token. */
@TauriPlugin
class PushPlugin(private val activity: Activity) : Plugin(activity) {
  @Command
  fun token(invoke: Invoke) {
    val out = JSObject()
    out.put("token", null)
    invoke.resolve(out)
  }
}
