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
  /** Agent notifications are on: keep the hosts connected for as long as they are. */
  var persistent: Boolean = false
  /** Connected hosts, for the ongoing notification's text. */
  var hosts: Int = 0
}

/**
 * Background grace for host connections (ui/src/state/background.rs). The UI says whether any
 * host connection is worth keeping (`setWanted`); while it is, leaving the app starts
 * [KeepAliveService] so Android doesn't freeze the process and drop the sockets, and coming back
 * stops it. The UI disconnects after the grace period, which clears `wanted` and stops the
 * service; the service also stops itself shortly after, in case the page never got to run.
 *
 * With agent notifications on (`persistent`), the service instead runs whenever a host is
 * connected, foreground or not, with no time limit and an ongoing "Connected to N hosts"
 * notification, so agent alerts keep arriving while the app is in the background.
 */
@TauriPlugin
class KeepAlivePlugin(private val activity: Activity) : Plugin(activity) {
  @Volatile private var wanted = false
  @Volatile private var persistent = false
  @Volatile private var hosts = 0

  @Command
  fun setWanted(invoke: Invoke) {
    val args = invoke.parseArgs(WantedArgs::class.java)
    wanted = args.enabled
    persistent = args.enabled && args.persistent && args.hosts > 0
    hosts = args.hosts
    if (persistent) {
      KeepAliveService.startPersistent(activity, args.hosts)
    } else if (!wanted || KeepAliveService.isPersistent) {
      KeepAliveService.stop(activity)
    }
    invoke.resolve()
  }

  // onPause, not onStop: the activity is still visible, so Android allows starting a foreground
  // service. A brief pause (a picker, the share sheet) stops it again before its notification shows.
  override fun onPause(activity: AppCompatActivity) {
    if (!persistent && wanted && !activity.isFinishing) KeepAliveService.start(activity)
  }

  override fun onResume(activity: AppCompatActivity) {
    if (!persistent) {
      KeepAliveService.stop(activity)
    } else if (!KeepAliveService.isPersistent) {
      // Asked while in the background, where Android refuses to start it: start it now.
      KeepAliveService.startPersistent(activity, hosts)
    }
  }
}
