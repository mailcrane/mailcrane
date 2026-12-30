package app.mailcrane.ui.message

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import androidx.core.content.FileProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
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

/**
 * The type [openAttachment] puts in its intent (#1262): lower case, trimmed, with no parameters
 * (`Text/HTML; charset=utf-8` is `text/html`), or `application/octet-stream` when nothing is left or what is left
 * isn't a `type/subtype` pair: the core shows a sender's `pdf` or `x-javascript` as written (#1696), and no other
 * app should be asked to open a half type.
 */
internal fun intentMimeType(mimeType: String): String {
    // A real type is ASCII. A non-ASCII one is never passed on: the core checks its own lower-casing, and
    // Android's differs for some letters (U+212A KELVIN SIGN becomes `k`), which would skip the check (#1547).
    if (mimeType.any { it.code > 127 }) return "application/octet-stream"
    val normalised = Intent.normalizeMimeType(mimeType.trim())?.trim().orEmpty()
    val halves = normalised.split('/')
    val isPair = halves.size == 2 && halves.all { it.isNotBlank() }
    return if (isPair) normalised else "application/octet-stream"
}

private val NUMBER_SUFFIX = Regex(" \\(\\d+\\)(?=\\.[^.]*$|$)")

/**
 * Whether the dialog says "Sent as …": the sender's name differs from the saved one, not counting the ` (2)` the
 * core adds to a name already taken, which isn't a disguise (#1264 review).
 */
internal fun sentAsDiffers(
    senderName: String,
    savedName: String,
): Boolean = senderName.isNotBlank() && senderName != savedName.replace(NUMBER_SUFFIX, "")

/**
 * Opens [file] in another app through the file provider. Returns false if no app can open it, or if the system
 * refused the intent with a `RuntimeException` (#3127): the reader stays open either way.
 */
fun openAttachment(
    context: Context,
    file: File,
    mimeType: String,
): Boolean {
    val uri = FileProvider.getUriForFile(context, "${context.packageName}.files", file)
    val intent =
        Intent(Intent.ACTION_VIEW)
            .setDataAndType(uri, intentMimeType(mimeType))
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
    return try {
        context.startActivity(Intent.createChooser(intent, null).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        true
    } catch (_: RuntimeException) {
        // ActivityNotFoundException included.
        false
    }
}

/**
 * Deletes the document [target] Save as's picker made, off the main thread (#2764): nothing, or only part of the file
 * (#2969), was written to it, so it mustn't sit there looking like the attachment. Best effort: a provider that can't
 * delete it leaves it. The caller checks first that it was empty before anything was written ([documentIsEmpty]): a
 * file the user chose to replace isn't the picker's to delete.
 */
suspend fun removeDocument(
    context: Context,
    target: Uri,
) {
    withContext(Dispatchers.IO) {
        try {
            DocumentsContract.deleteDocument(context.contentResolver, target)
        } catch (_: Exception) {
            // Not a document provider's, or it refused: left as it is.
        }
    }
}

/** The size of the document [target], off the main thread; null when its provider doesn't say. */
suspend fun documentSize(
    context: Context,
    target: Uri,
): Long? =
    withContext(Dispatchers.IO) {
        try {
            context.contentResolver.query(target, arrayOf(OpenableColumns.SIZE), null, null, null)?.use { cursor ->
                val column = cursor.getColumnIndex(OpenableColumns.SIZE)
                if (column >= 0 && cursor.moveToFirst() && !cursor.isNull(column)) cursor.getLong(column) else null
            }
        } catch (_: Exception) {
            null
        }
    }

/**
 * Whether the document [target] is empty, as the picker's new one is; false when its provider doesn't say. Asked before
 * a write, since only a document that was empty then may be deleted when the write fails (#2969 review): the picker also
 * hands back an existing file the user chose to replace, and a provider may still hold that whole after a failed write.
 */
suspend fun documentIsEmpty(
    context: Context,
    target: Uri,
): Boolean = documentSize(context, target) == 0L

/**
 * Save as's picked document (#2764). [remove] deletes it only if it was empty before the first copy into it, part-written
 * since or not (#2969): that's the picker's new document. A file the user chose to replace stays.
 */
class DocumentTarget internal constructor(
    private val copier: suspend (file: File) -> Boolean,
    private val isEmpty: suspend () -> Boolean,
    private val delete: suspend () -> Unit,
) : SaveTarget {
    /** Whether it was empty before the first copy, or null before one; read by [remove], maybe on another thread. */
    @Volatile private var wasEmpty: Boolean? = null

    /** The document [uri], reached through the app's [context]. */
    constructor(context: Context, uri: Uri) : this(
        { file -> copyToDocument(context, file, uri) },
        { documentIsEmpty(context, uri) },
        { removeDocument(context, uri) },
    )

    /**
     * Not cancellable (#2969 review): the blocking copy ends anyway when the screen is left, and its caller must hear
     * that it worked, or it would remove the finished file.
     */
    override suspend fun copy(file: File): Boolean =
        withContext(NonCancellable) {
            if (wasEmpty == null) wasEmpty = isEmpty()
            copier(file)
        }

    override suspend fun remove() {
        if (wasEmpty ?: isEmpty()) delete()
    }
}

/** Copies [file] to a document the user picked; false if it couldn't be, which may leave it part-written. */
suspend fun copyToDocument(
    context: Context,
    file: File,
    target: Uri,
): Boolean =
    withContext(Dispatchers.IO) {
        try {
            // The source first (#2969 review): opening the document may empty a file the user chose to replace, which
            // mustn't happen when there's nothing to copy (a decrypted file deleted as its message closed).
            file.inputStream().use { source ->
                context.contentResolver.openOutputStream(target)?.use { source.copyTo(it) } != null
            }
        } catch (_: Exception) {
            false
        }
    }
