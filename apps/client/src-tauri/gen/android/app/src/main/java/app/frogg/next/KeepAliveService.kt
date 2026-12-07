package app.frogg.next

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat

/**
 * Keeps the process running (not frozen, CPU awake) while the app is in the background, so host
 * sockets and their heartbeats survive a quick app switch. Started and stopped by
 * [KeepAlivePlugin]; never outlives [LIMIT_MS], and goes with the task when it is swiped away.
 */
class KeepAliveService : Service() {
  private val handler = Handler(Looper.getMainLooper())
  private val expire = Runnable { stopSelf() }
  private var wakeLock: PowerManager.WakeLock? = null

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    try {
      ServiceCompat.startForeground(
        this,
        NOTIFICATION_ID,
        notification(),
        ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC,
      )
    } catch (e: Exception) {
      // Not allowed right now (started too late, or the daily dataSync budget is spent).
      stopSelf()
      return START_NOT_STICKY
    }
    handler.removeCallbacks(expire)
    handler.postDelayed(expire, LIMIT_MS)
    if (wakeLock?.isHeld != true) {
      wakeLock = (getSystemService(Context.POWER_SERVICE) as PowerManager)
        .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "frogg:host-keepalive")
        .apply {
          setReferenceCounted(false)
          acquire(LIMIT_MS)
        }
    }
    return START_NOT_STICKY
  }

  // Android 15 ends dataSync services that run past their budget.
  override fun onTimeout(startId: Int, fgsType: Int) {
    stopSelf()
  }

  override fun onTaskRemoved(rootIntent: Intent?) {
    stopSelf()
  }

  override fun onDestroy() {
    handler.removeCallbacks(expire)
    wakeLock?.takeIf { it.isHeld }?.release()
    wakeLock = null
    super.onDestroy()
  }

  private fun notification(): android.app.Notification {
    val manager = getSystemService(NotificationManager::class.java)
    if (manager.getNotificationChannel(CHANNEL_ID) == null) {
      manager.createNotificationChannel(
        NotificationChannel(
          CHANNEL_ID,
          getString(R.string.keepalive_channel),
          NotificationManager.IMPORTANCE_LOW,
        ).apply { setShowBadge(false) },
      )
    }
    val open = packageManager.getLaunchIntentForPackage(packageName)?.let {
      PendingIntent.getActivity(
        this,
        0,
        it,
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
      )
    }
    return NotificationCompat.Builder(this, CHANNEL_ID)
      .setSmallIcon(R.drawable.ic_launcher_foreground)
      .setContentTitle(getString(R.string.keepalive_title))
      .setContentText(getString(R.string.keepalive_text))
      .setContentIntent(open)
      .setOngoing(true)
      .setSilent(true)
      .setCategory(NotificationCompat.CATEGORY_SERVICE)
      .setPriority(NotificationCompat.PRIORITY_LOW)
      .build()
  }

  companion object {
    private const val CHANNEL_ID = "host-keepalive"
    private const val NOTIFICATION_ID = 0x6b61
    /** The UI's grace period (`GRACE_MS` in background.rs) plus a margin for throttled timers. */
    const val LIMIT_MS = 16L * 60 * 1000

    fun start(context: Context) {
      try {
        ContextCompat.startForegroundService(context, Intent(context, KeepAliveService::class.java))
      } catch (e: Exception) {
        // Background start refused: the connections just get the OS's usual treatment.
      }
    }

    fun stop(context: Context) {
      context.stopService(Intent(context, KeepAliveService::class.java))
    }
  }
}
