package app.frogg.next

import android.app.Activity
import app.tauri.annotation.Command
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import com.google.firebase.messaging.FirebaseMessaging

/**
 * The FCM registration token for `push_device_token` (src-tauri/src/push.rs). Built only when
 * app/google-services.json is present (see app/build.gradle.kts); otherwise the nofcm stub is.
 * A tapped push carries `agentId` in its data; MainActivity turns that into a deep link.
 */
@TauriPlugin
class PushPlugin(private val activity: Activity) : Plugin(activity) {
  @Command
  fun token(invoke: Invoke) {
    FirebaseMessaging.getInstance().token.addOnCompleteListener { task ->
      val out = JSObject()
      if (task.isSuccessful) out.put("token", task.result) else out.put("token", null)
      invoke.resolve(out)
    }
  }
}
