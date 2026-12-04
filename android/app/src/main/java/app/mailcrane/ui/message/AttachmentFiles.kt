package app.mailcrane.ui.message

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.core.content.FileProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File

/**
 * Where opened attachments are written; cleared of files older than a day at start-up (M2-04). A decrypted
 * message's attachments go to [protectedAttachmentRoot] instead, and never stay (#526).
 */
fun attachmentCacheDir(context: Context): File = File(context.cacheDir, "attachments")

/** The part ids of a decrypted message's parts start with this (the core's `PROTECTED_PART_PREFIX`, #526). */
const val PROTECTED_PART_PREFIX = "pgp/"

/** Whether [partId] is a part of a decrypted message, whose saved file holds plaintext (#526). */
fun isProtectedPart(partId: String): Boolean = partId.startsWith(PROTECTED_PART_PREFIX)

/**
 * Where decrypted attachments are written under [attachments]: one folder for each open message, deleted
 * when the message closes ([MessageViewModel]) and all of them at start-up ([clearProtectedAttachments]).
 */
fun protectedAttachmentRoot(attachments: File): File = File(attachments, "protected")

/**
 * Deletes the decrypted attachments left from before [startedAt] (#526): a message open when the app was
 * stopped never closed its own. Later ones belong to a message this run already opened. Call off the main
 * thread.
 */
fun clearProtectedAttachments(
    attachments: File,
    startedAt: Long,
) {
    protectedAttachmentRoot(attachments).listFiles()?.forEach { f ->
        if (f.lastModified() < startedAt) f.deleteRecursively()
    }
}

/** How long a downloaded attachment is kept in the cache. */
private const val CACHE_MAX_AGE_MS = 24L * 60 * 60 * 1000

/** Deletes cached attachments older than a day. Call off the main thread. */
fun clearOldAttachments(
    context: Context,
    now: Long = System.currentTimeMillis(),
) = clearOldAttachments(attachmentCacheDir(context), now)

/** Deletes the files in [attachments] older than a day; folders (decrypted ones, #526) have their own rules. */
fun clearOldAttachments(
    attachments: File,
    now: Long,
) {
    attachments.listFiles()?.forEach { f ->
        if (f.isFile && now - f.lastModified() > CACHE_MAX_AGE_MS) f.delete()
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

/**
 * The core's `is_invisible` (`mailcrane-mime/src/filename.rs`), which `safe_filename` drops: format
 * characters such as the bidi controls and zero-width characters, then blank fillers. Listed here as
 * well as checked by type, so a phone whose Unicode tables are older than the core's misses none.
 */
private val INVISIBLE =
    listOf(
        0xAD..0xAD,
        0x600..0x605,
        0x61C..0x61C,
        0x6DD..0x6DD,
        0x70F..0x70F,
        0x890..0x891,
        0x8E2..0x8E2,
        0x180E..0x180E,
        0x200B..0x200F,
        0x202A..0x202E,
        0x2060..0x2064,
        0x2066..0x206F,
        0xFEFF..0xFEFF,
        0xFFF9..0xFFFB,
        0x110BD..0x110BD,
        0x110CD..0x110CD,
        0x13430..0x1343F,
        0x1BCA0..0x1BCA3,
        0x1D173..0x1D17A,
        0xE0001..0xE0001,
        0xE0020..0xE007F,
        0x34F..0x34F,
        0x115F..0x1160,
        0x2800..0x2800,
        0x3164..0x3164,
        0xFFA0..0xFFA0,
    )

/** Whether `safe_filename` drops code point [cp] from a name. */
private fun droppedFromName(cp: Int): Boolean =
    Character.isISOControl(cp) ||
        Character.getType(cp) == Character.FORMAT.toInt() ||
        INVISIBLE.any { cp in it } ||
        (cp < 0x80 && cp.toChar() in "<>:\"|?*")

/**
 * The extension [name] gets on disk. The core's `safe_filename` (which names the saved file) drops
 * control and invisible characters and `< > : " | ? *`, and trims trailing dots and blanks, so
 * `update.apk.` and `update.ap<U+200B>k` are both saved as `update.apk` (#1258). Dropping more here
 * than the core does only makes the check stricter, never weaker.
 */
private fun extensionOnDisk(name: String): String {
    val last = name.substringAfterLast('/').substringAfterLast('\\')
    val cleaned = StringBuilder()
    var i = 0
    while (i < last.length) {
        val cp = last.codePointAt(i)
        if (!droppedFromName(cp)) cleaned.appendCodePoint(cp)
        i += Character.charCount(cp)
    }
    return cleaned
        .toString()
        .trimEnd { it == '.' || it.isWhitespace() }
        .substringAfterLast('.', "")
        .lowercase()
}

/** Whether opening a file called [name] (or of [mimeType]) should be confirmed first. */
fun isRiskyAttachment(
    name: String,
    mimeType: String,
): Boolean {
    val type = mimeType.substringBefore(';').trim().lowercase()
    return extensionOnDisk(name) in RISKY_EXTENSIONS ||
        type in RISKY_MIME_TYPES ||
        type.contains("javascript")
}

/**
 * Whether opening an attachment asks first (#1258). [savedName] is the name the core wrote the file
 * under, the one the opening app sees. The sender's [name] still counts: cleaning can also remove an
 * extension (`.html` is saved as `html`).
 */
fun asksBeforeOpening(
    name: String,
    savedName: String,
    mimeType: String,
): Boolean = isRiskyAttachment(savedName, mimeType) || isRiskyAttachment(name, mimeType)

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
