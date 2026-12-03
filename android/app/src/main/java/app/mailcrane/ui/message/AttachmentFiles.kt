package app.mailcrane.ui.message

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.core.content.FileProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File

/** Where opened attachments are written; cleared of files older than a day at start-up (M2-04). */
fun attachmentCacheDir(context: Context): File = File(context.cacheDir, "attachments")

/** How long a downloaded attachment is kept in the cache. */
private const val CACHE_MAX_AGE_MS = 24L * 60 * 60 * 1000

/** Deletes cached attachments older than a day. Call off the main thread. */
fun clearOldAttachments(
    context: Context,
    now: Long = System.currentTimeMillis(),
) {
    attachmentCacheDir(context).listFiles()?.forEach { f ->
        if (now - f.lastModified() > CACHE_MAX_AGE_MS) f.delete()
    }
}

/** File types that can run code or scripts when opened; opening them asks first. */
private val RISKY_EXTENSIONS =
    setOf(
        "apk",
        "aab",
        "xapk",
        "exe",
        "msi",
        "bat",
        "cmd",
        "com",
        "scr",
        "ps1",
        "vbs",
        "js",
        "jse",
        "jar",
        "sh",
        "html",
        "htm",
        "xhtml",
        "svg",
        "hta",
        "lnk",
        "dll",
        "app",
        "dmg",
        "pkg",
        "deb",
        "rpm",
        "py",
        "wsf",
        "reg",
    )

/** Active types a viewer may run (scripts, or HTML that a browser renders); opening them asks first. */
private val RISKY_MIME_TYPES =
    setOf(
        "application/vnd.android.package-archive",
        "application/x-msdownload",
        "text/html",
        "application/xhtml+xml",
        "image/svg+xml",
    )

/** Blank characters that aren't format characters, which `safe_filename` drops too (#1258). */
private val FILLERS = setOf('\u034F', '\u115F', '\u1160', '\u2800', '\u3164', '\uFFA0')

/**
 * The extension [name] gets on disk. The core's `safe_filename` (which names the saved file) drops
 * control and invisible characters and `< > : " | ? *`, and trims trailing dots and blanks, so
 * `update.apk.` and `update.ap<U+200B>k` are both saved as `update.apk` (#1258). Dropping more here
 * than the core does only makes the check stricter, never weaker.
 */
private fun extensionOnDisk(name: String): String {
    val last = name.substringAfterLast('/').substringAfterLast('\\')
    val cleaned =
        buildString {
            for (c in last) {
                val dropped =
                    Character.isISOControl(c) ||
                        Character.getType(c) == Character.FORMAT.toInt() ||
                        c in FILLERS ||
                        c in "<>:\"|?*"
                if (!dropped) append(c)
            }
        }.trimEnd { it == '.' || it.isWhitespace() }
    return cleaned.substringAfterLast('.', "").lowercase()
}

/**
 * Whether opening [name] (or a file of [mimeType]) should be confirmed first. Call it with the name
 * the saved file has: that's the name the opening app sees (#1258).
 */
fun isRiskyAttachment(
    name: String,
    mimeType: String,
): Boolean {
    val type = mimeType.substringBefore(';').trim().lowercase()
    return extensionOnDisk(name) in RISKY_EXTENSIONS ||
        type in RISKY_MIME_TYPES ||
        type.contains("javascript")
}

/** Opens [file] in another app through the file provider. Returns false if no app can open it. */
fun openAttachment(
    context: Context,
    file: File,
    mimeType: String,
): Boolean {
    val uri = FileProvider.getUriForFile(context, "${context.packageName}.files", file)
    val intent =
        Intent(Intent.ACTION_VIEW)
            .setDataAndType(uri, mimeType.ifBlank { "application/octet-stream" })
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
    return try {
        context.startActivity(Intent.createChooser(intent, null).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        true
    } catch (_: ActivityNotFoundException) {
        false
    }
}

/** Copies [file] to a document the user picked. */
suspend fun copyToDocument(
    context: Context,
    file: File,
    target: Uri,
): Boolean =
    withContext(Dispatchers.IO) {
        try {
            context.contentResolver.openOutputStream(target)?.use { out ->
                file.inputStream().use { it.copyTo(out) }
            } !=
                null
        } catch (_: Exception) {
            false
        }
    }
