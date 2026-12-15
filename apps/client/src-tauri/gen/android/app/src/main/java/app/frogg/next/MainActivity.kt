package app.frogg.next

import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.view.View
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

class MainActivity : TauriActivity() {
  /**
   * Text shared from another app (ACTION_SEND text/plain) arrives as a
   * `frogg-next://share?text=…` deep link, so the deep-link plugin hands it to the UI, which
   * opens a new session with it as the prompt.
   */
  private fun asShareLink(intent: Intent?): Intent? {
    if (intent?.action != Intent.ACTION_SEND || intent.type?.startsWith("text/") != true) return intent
    val text = listOfNotNull(
      intent.getStringExtra(Intent.EXTRA_SUBJECT),
      intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString(),
    ).filter { it.isNotBlank() }.distinct().joinToString("\n\n")
    if (text.isBlank()) return intent
    return Intent(Intent.ACTION_VIEW, Uri.parse("frogg-next://share?text=" + Uri.encode(text)))
  }

  /**
   * A tapped agent notification (tauri-plugin-notification puts the notification's JSON, with
   * the `agentId`/`serverId` extras src-tauri's `notify` set, in the launch intent) becomes
   * `frogg-next://notification?agentId=…[&serverId=…]`, which the UI opens as that session.
   */
  private fun asNotificationLink(intent: Intent?): Intent? {
    val json = intent?.getStringExtra("LocalNotficationObject") ?: return intent
    val extra = try {
      org.json.JSONObject(json).optJSONObject("extra")
    } catch (e: Exception) {
      null
    } ?: return intent
    val agentId = extra.optString("agentId").takeIf { it.isNotBlank() } ?: return intent
    var link = "frogg-next://notification?agentId=" + Uri.encode(agentId)
    extra.optString("serverId").takeIf { it.isNotBlank() }?.let {
      link += "&serverId=" + Uri.encode(it)
    }
    return Intent(Intent.ACTION_VIEW, Uri.parse(link))
  }

  private fun route(intent: Intent?): Intent? = asNotificationLink(asShareLink(intent))

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(route(intent) ?: intent)
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    route(intent)?.let { setIntent(it) }
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // Edge-to-edge (enforced from targetSdk 35) ignores adjustResize, so the WebView would sit
    // under the keyboard. Pad the content by the system bars and the IME instead: the page's
    // viewport shrinks while the keyboard is up, so the composer stays above it.
    val content = findViewById<View>(android.R.id.content)
    ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
      val bars = insets.getInsets(
        WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
      )
      val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
      view.setPadding(bars.left, bars.top, bars.right, maxOf(bars.bottom, ime.bottom))
      WindowInsetsCompat.CONSUMED
    }
  }
}
