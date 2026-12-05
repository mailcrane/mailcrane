package app.mailcrane.ui.compose

import android.content.ContentResolver
import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import app.mailcrane.core.ComposeAttachment
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.ByteArrayOutputStream
import java.io.InputStream

/**
 * The most a message's attachments may add up to, and so the largest single file read in. It mirrors the core's
 * `mailcrane_mime::MAX_ATTACHMENT_BYTES` (35 MiB, `core/crates/mailcrane-mime/src/build.rs`), which refuses more
 * at Send; checking here tells the person when they pick the file instead (#1315).
 */
internal const val MAX_ATTACHMENT_BYTES = 35L * 1024 * 1024

/**
 * [MAX_ATTACHMENT_BYTES] as the notice shows it: "35 MB", as the limit is known, and not the "37 MB" that the
 * decimal units of `Formatter.formatShortFileSize` give for 35 MiB. It rounds down, so no file is promised to fit
 * that doesn't.
 */
internal const val MAX_ATTACHMENT_LABEL_BYTES = 35_000_000L

/** Why a picked file wasn't attached (#1315). */
enum class RefusedReason {
    /** Over [MAX_ATTACHMENT_BYTES] alone, or together with the files already attached. */
    TOO_LARGE,

    /** The providing app didn't give its contents. */
    UNREADABLE,
}

/** A picked file that wasn't attached: its [name] as the providing app gave it, and its [size] when known. */
data class RefusedFile(
    val name: String,
    val reason: RefusedReason,
    val size: Long? = null,
)

/** What came of a pick: the [files] read in, and the [refused] ones, each with its reason. */
data class PickedFiles(
    val files: List<ComposeAttachment>,
    val refused: List<RefusedFile>,
)

/**
 * Reads picked files (M2-04): name and type from the provider, contents into memory. A file that can't be read,
 * or is over [MAX_ATTACHMENT_BYTES], is refused with its reason, never silently left out (#1315). Any app can
 * provide a document and report any size, or none, or stream without end, so the read stops after
 * [MAX_ATTACHMENT_BYTES] + 1 bytes whatever the reported size says.
 */
suspend fun readAttachments(
    context: Context,
    uris: List<Uri>,
): PickedFiles =
    withContext(Dispatchers.IO) {
        val resolver = context.contentResolver
        val files = mutableListOf<ComposeAttachment>()
        val refused = mutableListOf<RefusedFile>()
        for (uri in uris) {
            when (val read = readOne(resolver, uri)) {
                is ReadOutcome.Read -> files += read.file
                is ReadOutcome.Refused -> refused += read.file
            }
        }
        PickedFiles(files, refused)
    }

private sealed interface ReadOutcome {
    data class Read(
        val file: ComposeAttachment,
    ) : ReadOutcome

    data class Refused(
        val file: RefusedFile,
    ) : ReadOutcome
}

/** The file at [uri] read in, or why not. */
private fun readOne(
    resolver: ContentResolver,
    uri: Uri,
): ReadOutcome {
    var name = FALLBACK_NAME
    var size: Long? = null
    val refuse = { reason: RefusedReason, known: Long? -> ReadOutcome.Refused(RefusedFile(name, reason, known)) }
    return try {
        resolver
            .query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)
            ?.use {
                if (it.moveToFirst()) {
                    name = it.getString(0)?.takeIf(String::isNotBlank) ?: name
                    if (!it.isNull(1)) size = it.getLong(1).takeIf { s -> s >= 0 }
                }
            }
        val reported = size
        if (reported != null && reported > MAX_ATTACHMENT_BYTES) return refuse(RefusedReason.TOO_LARGE, reported)
        val input = resolver.openInputStream(uri) ?: return refuse(RefusedReason.UNREADABLE, null)
        // More than the limit although the provider reported less, or nothing: its real size is unknown.
        val bytes = input.use { readAtMost(it, MAX_ATTACHMENT_BYTES) } ?: return refuse(RefusedReason.TOO_LARGE, null)
        ReadOutcome.Read(ComposeAttachment(name, resolver.getType(uri) ?: "application/octet-stream", bytes))
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        refuse(RefusedReason.UNREADABLE, null)
    }
}

/**
 * All of [input] if it holds at most [limit] bytes, or null if it holds more. It never reads more than [limit] + 1
 * bytes, so an endless stream costs no more than a file at the limit.
 */
internal fun readAtMost(
    input: InputStream,
    limit: Long,
): ByteArray? {
    val out = ByteArrayOutputStream()
    val buffer = ByteArray(READ_CHUNK)
    var total = 0L
    while (true) {
        // Up to one byte past the limit: the byte that shows there is more.
        val want = minOf(buffer.size.toLong(), limit + 1 - total).toInt()
        val n = input.read(buffer, 0, want)
        if (n < 0) return out.toByteArray()
        total += n
        if (total > limit) return null
        out.write(buffer, 0, n)
    }
}

/** The name of a picked file whose provider gives none. */
private const val FALLBACK_NAME = "attachment"

private const val READ_CHUNK = 64 * 1024
