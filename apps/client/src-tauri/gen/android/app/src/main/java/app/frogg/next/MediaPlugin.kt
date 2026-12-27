package app.frogg.next

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentValues
import android.content.Context
import android.os.Environment
import android.provider.MediaStore
import androidx.core.content.FileProvider
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.File
import java.io.IOException
import kotlin.concurrent.thread

@InvokeArg
class SaveImageArgs {
  lateinit var path: String
  lateinit var name: String
  lateinit var mime: String
}

@InvokeArg
class CopyImageArgs {
  lateinit var path: String
}

/**
 * Copies images to the clipboard, and saves images to the gallery for the lightbox's Save button (src-tauri/src/android_media.rs).
 * The WebView ignores `<a download>`, so Rust writes the bytes to the cache and this copies them
 * into MediaStore under Pictures/Frogg. minSdk is 29: scoped storage, no storage permission.
 */
@TauriPlugin
class MediaPlugin(private val activity: Activity) : Plugin(activity) {
  /** The file is under the cache, which res/xml/file_paths.xml shares through the FileProvider. */
  @Command
  fun copyImage(invoke: Invoke) {
    try {
      val args = invoke.parseArgs(CopyImageArgs::class.java)
      val uri = FileProvider.getUriForFile(
        activity,
        activity.packageName + ".fileprovider",
        File(args.path),
      )
      val clipboard = activity.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
      clipboard.setPrimaryClip(ClipData.newUri(activity.contentResolver, "Image", uri))
      invoke.resolve(JSObject())
    } catch (ex: Exception) {
      invoke.reject(ex.message ?: "Couldn't copy the image")
    }
  }

  @Command
  fun saveImage(invoke: Invoke) {
    val args = try {
      invoke.parseArgs(SaveImageArgs::class.java)
    } catch (ex: Exception) {
      invoke.reject(ex.message ?: "Bad arguments")
      return
    }
    // Off the main thread: the copy can be several MB.
    thread(name = "frogg-save-image") {
      try {
        val resolver = activity.contentResolver
        val values = ContentValues().apply {
          put(MediaStore.Images.Media.DISPLAY_NAME, args.name)
          put(MediaStore.Images.Media.MIME_TYPE, args.mime)
          put(MediaStore.Images.Media.RELATIVE_PATH, Environment.DIRECTORY_PICTURES + "/Frogg")
          put(MediaStore.Images.Media.IS_PENDING, 1)
        }
        val collection = MediaStore.Images.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
        val uri = resolver.insert(collection, values)
          ?: throw IOException("The gallery refused the image")
        try {
          val out = resolver.openOutputStream(uri)
            ?: throw IOException("Couldn't open the gallery entry")
          out.use { o -> File(args.path).inputStream().use { it.copyTo(o) } }
          val done = ContentValues().apply { put(MediaStore.Images.Media.IS_PENDING, 0) }
          resolver.update(uri, done, null, null)
        } catch (ex: Exception) {
          resolver.delete(uri, null, null)
          throw ex
        }
        val ret = JSObject()
        ret.put("uri", uri.toString())
        invoke.resolve(ret)
      } catch (ex: Exception) {
        invoke.reject(ex.message ?: "Couldn't save the image")
      }
    }
  }
}
