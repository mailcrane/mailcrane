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
 * or doesn't fit in what is left of [budget] (the limit less the files already attached), is refused with its reason,
 * never silently left out (#1315). Only what fits is kept in memory, so a pick of several large files never holds
 * more than the limit. Any app can provide a document and report any size, or none, or stream without end, so the
 * read stops after [MAX_ATTACHMENT_BYTES] + 1 bytes whatever the reported size says.
 */
suspend fun readAttachments(
    context: Context,
    uris: List<Uri>,
    budget: Long = MAX_ATTACHMENT_BYTES,
): PickedFiles =
    withContext(Dispatchers.IO) {
        val resolver = context.contentResolver
        val files = mutableListOf<ComposeAttachment>()
        val refused = mutableListOf<RefusedFile>()
        var left = budget.coerceIn(0, MAX_ATTACHMENT_BYTES)
        for (uri in uris) {
            when (val read = readOne(resolver, uri, left)) {
                is ReadOutcome.Read -> {
                    files += read.file
                    left -= read.file.bytes.size
                }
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

/** The file at [uri] read in if it holds at most [left] bytes, or why not. */
private fun readOne(
    resolver: ContentResolver,
    uri: Uri,
    left: Long,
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
        if (reported != null && reported > left) return refuse(RefusedReason.TOO_LARGE, reported)
        val input = resolver.openInputStream(uri) ?: return refuse(RefusedReason.UNREADABLE, null)
        input.use {
            val bytes = readAtMost(it, left, expected = reported)
            if (bytes == null) {
                // More than fits, although the provider reported less, or nothing: count the rest, up to the limit
                // and without keeping it, to say how large it is; past the limit its size is unknown.
                val seen = left + 1 + countAtMost(it, MAX_ATTACHMENT_BYTES - left - 1)
                return refuse(RefusedReason.TOO_LARGE, seen.takeIf { n -> n <= MAX_ATTACHMENT_BYTES })
            }
            ReadOutcome.Read(ComposeAttachment(name, resolver.getType(uri) ?: "application/octet-stream", bytes))
        }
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
    expected: Long? = null,
): ByteArray? {
    // Sized from the reported size when there is one, so a large file isn't copied as the buffer grows.
    val initial = expected?.let { minOf(it, limit) }?.coerceAtLeast(READ_CHUNK.toLong())?.toInt() ?: READ_CHUNK
    val out = ByteArrayOutputStream(initial)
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

/**
 * How many more bytes [input] holds, reading and dropping them, up to [limit] + 1: a result over [limit] means
 * there are more.
 */
internal fun countAtMost(
    input: InputStream,
    limit: Long,
): Long {
    val buffer = ByteArray(READ_CHUNK)
    var total = 0L
    while (total <= limit) {
        val n = input.read(buffer, 0, minOf(buffer.size.toLong(), limit + 1 - total).toInt())
        if (n < 0) break
        total += n
    }
    return total
}

/** The name of a picked file whose provider gives none. */
private const val FALLBACK_NAME = "attachment"

private const val READ_CHUNK = 64 * 1024
