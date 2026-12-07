package app.frogg.next

import android.app.Activity
import androidx.appcompat.app.AppCompatActivity
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.Plugin

@InvokeArg
class WantedArgs {
  var enabled: Boolean = false
}

/**
 * Background grace for host connections (ui/src/state/background.rs). The UI says whether any
 * host connection is worth keeping (`setWanted`); while it is, leaving the app starts
 * [KeepAliveService] so Android doesn't freeze the process and drop the sockets, and coming back
 * stops it. The UI disconnects after the grace period, which clears `wanted` and stops the
 * service; the service also stops itself shortly after, in case the page never got to run.
 */
@TauriPlugin
class KeepAlivePlugin(private val activity: Activity) : Plugin(activity) {
  @Volatile private var wanted = false

  @Command
  fun setWanted(invoke: Invoke) {
    val args = invoke.parseArgs(WantedArgs::class.java)
    wanted = args.enabled
    if (!wanted) KeepAliveService.stop(activity)
    invoke.resolve()
  }

  // onPause, not onStop: the activity is still visible, so Android allows starting a foreground
  // service. A brief pause (a picker, the share sheet) stops it again before its notification shows.
  override fun onPause(activity: AppCompatActivity) {
    if (wanted && !activity.isFinishing) KeepAliveService.start(activity)
  }

  override fun onResume(activity: AppCompatActivity) {
    KeepAliveService.stop(activity)
  }
}
