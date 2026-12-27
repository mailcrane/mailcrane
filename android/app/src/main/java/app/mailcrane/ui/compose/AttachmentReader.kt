package app.mailcrane.ui.compose

import android.content.ContentResolver
import android.content.Context
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Process
import android.provider.OpenableColumns
import app.mailcrane.core.ComposeAttachment
import app.mailcrane.core.wellFormedUtf16
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.isActive
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import java.io.ByteArrayOutputStream
import java.io.InputStream

/**
 * The most a message's attachments may add up to, and so the largest single file read in: 35 MB in the decimal
 * units the chips and the notice show sizes in (`Formatter.formatShortFileSize`), so what the notice says is what
 * is checked (#1315 review). The core's `mailcrane_mime::MAX_ATTACHMENT_BYTES` (35 MiB,
 * `core/crates/mailcrane-mime/src/build.rs`) refuses more at Send; this is a little under it, so a file accepted
 * here is never refused there.
 */
internal const val MAX_ATTACHMENT_BYTES = 35_000_000L

/** Why a picked file wasn't attached (#1315). */
enum class RefusedReason {
    /** Over [MAX_ATTACHMENT_BYTES] alone, or together with the files already attached. */
    TOO_LARGE,

    /** The providing app didn't give its contents. */
    UNREADABLE,

    /** The providing app stopped answering before this file was read (#2028): trying again may work. */
    TIMED_OUT,

    /** The same contents as a file already attached (#1442). */
    ALREADY_ATTACHED,

    /** Not a `content://` link, or one to this app's own files (#1341): never opened. */
    NOT_ALLOWED,

    /** Past the [MAX_SHARED_FILES] one pick or share can add (#1341): never opened. */
    TOO_MANY,
}

/** The most files one pick or share reads (#1341); each one past it is refused as [RefusedReason.TOO_MANY]. */
internal const val MAX_SHARED_FILES = 50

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
    shared: Boolean = false,
    granted: Boolean = true,
): PickedFiles = readInto(context, uris, budget, shared, granted, ReadSoFar())

/**
 * What a read has settled so far, file by file in order (#1341 review), so a shared read given up after its timeout
 * keeps the files already read. Written by the read, read by the caller that gave up on it, so it is locked.
 */
private class ReadSoFar {
    private val files = mutableListOf<ComposeAttachment>()
    private val refused = mutableListOf<RefusedFile>()
    private var settled = 0

    @Synchronized
    fun read(file: ComposeAttachment) {
        files += file
        settled++
    }

    @Synchronized
    fun refused(file: RefusedFile) {
        refused += file
        settled++
    }

    /** What was read, and every link not settled yet refused with [reason]. */
    @Synchronized
    fun picked(
        uris: List<Uri>,
        reason: RefusedReason? = null,
    ): PickedFiles =
        PickedFiles(
            files.toList(),
            refused.toList() +
                if (reason == null) emptyList() else uris.drop(settled).map { RefusedFile(unopenedName(it), reason) },
        )
}

private suspend fun readInto(
    context: Context,
    uris: List<Uri>,
    budget: Long,
    shared: Boolean,
    granted: Boolean,
    soFar: ReadSoFar,
    progress: () -> Unit = {},
): PickedFiles =
    withContext(Dispatchers.IO) {
        val resolver = context.contentResolver
        var left = budget.coerceIn(0, MAX_ATTACHMENT_BYTES)
        for ((index, uri) in uris.withIndex()) {
            // A read given up on (readTimed's timeout) stops here, before the next file.
            ensureActive()
            // Refused before anything is asked of the provider (#1341): a link another app shared may point at
            // this app's own files, which its own process could read.
            val reason =
                when {
                    shared && index >= MAX_SHARED_FILES -> RefusedReason.TOO_MANY
                    !mayRead(context, uri, granted = !shared || granted) -> RefusedReason.NOT_ALLOWED
                    else -> null
                }
            if (reason != null) {
                soFar.refused(RefusedFile(unopenedName(uri), reason))
                continue
            }
            // A read given up on, or replaced by a new one, stops within a chunk, even mid-file (#1960 review).
            when (val read = readOne(resolver, uri, left, stopped = { !isActive }, progress = progress)) {
                is ReadOutcome.Read -> {
                    soFar.read(read.file)
                    left -= read.file.bytes.size
                }
                is ReadOutcome.Refused -> soFar.refused(read.file)
            }
        }
        soFar.picked(uris)
    }

/**
 * Whether [uri] may be read for an attachment (#1341): only a `content://` link, and only one whose provider isn't
 * this app's. A file path (`file://`, which could name the app's private files), any other scheme, and a link to
 * any provider of this package (its FileProvider isn't exported, but its own process can read it) are refused. The
 * `userId@` an authority may start with is stripped first, as the system does. A provider the system doesn't show
 * this app (package visibility) isn't this app's, and opening it decides.
 *
 * A provider guarded by a permission this app holds (READ_CONTACTS, for the contacts provider) is refused too: this
 * app could read it without the sender's grant, so a sender with no access could have it attach the user's contacts.
 * Nothing tells a grant apart from that access, so a contact shared with a grant is refused as well (#1341 review).
 *
 * Not [granted] (a share that didn't grant this link, see [ComposePrefill.filesGranted]), nothing is read. A
 * provider's read check also passes on any URI grant this app holds (`ContentProvider.enforceReadPermissionInner`
 * ends in `checkUriPermission`, and providers that check in code, such as MediaProvider, accept grants too), such as
 * one from an earlier Attach pick, so a sender that never had the file could otherwise have it attached (#1341
 * review). With the grant, the system checked the sender's own access before the intent was delivered
 * (`UriGrantsManagerService.checkGrantUriPermissionUnlocked`); `Intent.migrateExtraStreamToClipData` grants every
 * stream of a `SEND` or `SEND_MULTIPLE` that way.
 */
internal fun mayRead(
    context: Context,
    uri: Uri,
    granted: Boolean = true,
): Boolean {
    if (!granted || !uri.scheme.equals(ContentResolver.SCHEME_CONTENT, ignoreCase = true)) return false
    val authority = uri.authority?.substringAfterLast('@')?.takeIf(String::isNotEmpty) ?: return false
    val provider =
        try {
            context.packageManager.resolveContentProvider(authority, 0)
        } catch (_: Exception) {
            // Can't tell whose it is: refused, never read.
            return false
        } ?: return true
    if (provider.packageName == context.packageName || provider.applicationInfo?.uid == Process.myUid()) return false
    val path = uri.path.orEmpty()
    val guards =
        listOfNotNull(provider.readPermission) +
            provider.pathPermissions
                .orEmpty()
                .filter { it.match(path) }
                .mapNotNull { it.readPermission }
    return guards.none { context.checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED }
}

/** How long the files of one share may take to read (#1341 review): a provider that never answers can't keep Send off. */
internal const val SHARED_READ_TIMEOUT_MS = 30_000L

/**
 * How long an Attach pick may go without progress before it is given up (#1960, #2028): longer than a share's, as the
 * person chose the files and a cloud provider downloads on open. Every chunk of bytes, and every answer to a query or
 * an open, starts it again, so a slow but steady download is never cut, while a provider that never answers still
 * can't keep Send off. A provider that downloads a whole file inside one open call must return from it within this time.
 */
internal const val PICK_READ_TIMEOUT_MS = 120_000L

/** The most one Attach pick may take in all, however steadily it trickles in (#2028): 30 minutes. */
internal const val PICK_READ_CEILING_MS = 30 * 60_000L

/** Counts the time since a read last made progress (#2028). Written by the read, read by the caller waiting on it. */
private class Progress {
    @Volatile private var at = System.nanoTime()

    fun tick() {
        at = System.nanoTime()
    }

    fun idleMillis(): Long = (System.nanoTime() - at) / 1_000_000
}

/** Reads that outlive a timed-out [readTimed]: a blocked provider call can't be interrupted, only left. */
private val sharedReads = CoroutineScope(SupervisorJob() + Dispatchers.IO)

/**
 * Reads the files another app shared (#1341), as [readAttachments] with the share's limits. One that hasn't ended
 * after [timeoutMillis] (real time) is given up: the files read by then are kept, every other one is refused as
 * [RefusedReason.TIMED_OUT], and the read left running is cancelled at its next file. A share's total time is fixed
 * (#2028): it reads at most [MAX_SHARED_FILES] files, from a sender that can be any app.
 */
suspend fun readSharedFiles(
    context: Context,
    uris: List<Uri>,
    budget: Long,
    granted: Boolean,
    timeoutMillis: Long = SHARED_READ_TIMEOUT_MS,
): PickedFiles = readTimed(context, uris, budget, shared = true, granted = granted, timeoutMillis = timeoutMillis)

/**
 * Reads the files of an Attach pick (#1960), as [readAttachments]. It is given up once [timeoutMillis] (real time)
 * pass with no progress (#2028), or after [ceilingMillis] in all, as [readSharedFiles] is: the files read by then are
 * kept and every other one is refused as [RefusedReason.TIMED_OUT]. The system picker granted the links, and a
 * share's file count cap doesn't apply.
 */
suspend fun readPickedFiles(
    context: Context,
    uris: List<Uri>,
    budget: Long,
    timeoutMillis: Long = PICK_READ_TIMEOUT_MS,
    ceilingMillis: Long = PICK_READ_CEILING_MS,
): PickedFiles =
    readTimed(
        context,
        uris,
        budget,
        shared = false,
        granted = true,
        timeoutMillis = timeoutMillis,
        stall = true,
        ceilingMillis = ceilingMillis,
    )

private suspend fun readTimed(
    context: Context,
    uris: List<Uri>,
    budget: Long,
    shared: Boolean,
    granted: Boolean,
    timeoutMillis: Long,
    stall: Boolean = false,
    ceilingMillis: Long = timeoutMillis,
): PickedFiles {
    // The application's context: a read left running after the timeout mustn't hold the activity.
    val app = context.applicationContext
    val soFar = ReadSoFar()
    val progress = Progress()
    val tick: () -> Unit = if (stall) progress::tick else ({})
    val read = sharedReads.async { readInto(app, uris, budget, shared, granted, soFar, tick) }
    return try {
        withContext(Dispatchers.IO) { awaitRead(read, progress, timeoutMillis, stall, ceilingMillis) }
            ?: soFar.picked(uris, RefusedReason.TIMED_OUT).also { read.cancel() }
    } catch (e: CancellationException) {
        read.cancel()
        throw e
    }
}

/**
 * What [read] returns, or null once it is given up (#2028): with [stall], when [timeoutMillis] pass with no
 * [progress], or [ceilingMillis] in all; without, [timeoutMillis] in all. The wait is on the caller's side, so a
 * provider call that never returns can't hold it.
 */
private suspend fun awaitRead(
    read: Deferred<PickedFiles>,
    progress: Progress,
    timeoutMillis: Long,
    stall: Boolean,
    ceilingMillis: Long,
): PickedFiles? {
    val started = System.nanoTime()
    while (true) {
        val elapsed = (System.nanoTime() - started) / 1_000_000
        val wait =
            if (stall) {
                minOf(timeoutMillis - progress.idleMillis(), ceilingMillis - elapsed)
            } else {
                timeoutMillis - elapsed
            }
        if (wait <= 0) return null
        withTimeoutOrNull(wait) { read.await() }?.let { return it }
    }
}

/** A name for a link refused without opening it (#1341): its last path part, cut short, or "attachment". */
private fun unopenedName(uri: Uri): String =
    runCatching { uri.lastPathSegment }
        .getOrNull()
        ?.takeIf(String::isNotBlank)
        ?.take(MAX_UNOPENED_NAME)
        ?: FALLBACK_NAME

private sealed interface ReadOutcome {
    data class Read(
        val file: ComposeAttachment,
    ) : ReadOutcome

    data class Refused(
        val file: RefusedFile,
    ) : ReadOutcome
}

/**
 * The file at [uri] read in if it holds at most [left] bytes, or why not. Once [stopped] says so, it throws
 * [CancellationException] at the next chunk and closes the stream, keeping nothing.
 */
private fun readOne(
    resolver: ContentResolver,
    uri: Uri,
    left: Long,
    stopped: () -> Boolean,
    progress: () -> Unit = {},
): ReadOutcome {
    progress()
    var name = FALLBACK_NAME
    var size: Long? = null
    val refuse = { reason: RefusedReason, known: Long? -> ReadOutcome.Refused(RefusedFile(name, reason, known)) }
    return try {
        resolver
            .query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)
            ?.use {
                progress()
                if (it.moveToFirst()) {
                    name = it.getString(0)?.takeIf(String::isNotBlank)?.let(::wellFormedUtf16) ?: name
                    if (!it.isNull(1)) size = it.getLong(1).takeIf { s -> s >= 0 }
                }
            }
        val reported = size
        if (reported != null && reported > left) return refuse(RefusedReason.TOO_LARGE, reported)
        val input = resolver.openInputStream(uri) ?: return refuse(RefusedReason.UNREADABLE, null)
        progress()
        input.use {
            val bytes = readAtMost(it, left, expected = reported, stopped = stopped, progress = progress)
            if (bytes == null) {
                // More than fits, although the provider reported less, or nothing: count the rest, up to the limit
                // and without keeping it, to say how large it is; past the limit its size is unknown.
                val seen = left + 1 + countAtMost(it, MAX_ATTACHMENT_BYTES - left - 1, stopped, progress)
                return refuse(RefusedReason.TOO_LARGE, seen.takeIf { n -> n <= MAX_ATTACHMENT_BYTES })
            }
            val type = resolver.getType(uri)?.let(::wellFormedUtf16) ?: "application/octet-stream"
            ReadOutcome.Read(ComposeAttachment(name, type, bytes))
        }
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        refuse(RefusedReason.UNREADABLE, null)
    }
}

/**
 * All of [input] if it holds at most [limit] bytes, or null if it holds more. It never reads more than [limit] + 1
 * bytes, so an endless stream costs no more than a file at the limit. Before each chunk it asks [stopped], and
 * throws [CancellationException] once that says the read was given up (#1960 review). Each chunk that arrives is
 * reported to [progress] (#2028).
 */
internal fun readAtMost(
    input: InputStream,
    limit: Long,
    expected: Long? = null,
    stopped: () -> Boolean = { false },
    progress: () -> Unit = {},
): ByteArray? {
    // Sized from the reported size when there is one, so a large file isn't copied as the buffer grows.
    val initial = expected?.let { minOf(it, limit) }?.coerceAtLeast(READ_CHUNK.toLong())?.toInt() ?: READ_CHUNK
    val out = ByteArrayOutputStream(initial)
    val buffer = ByteArray(READ_CHUNK)
    var total = 0L
    while (true) {
        if (stopped()) throw CancellationException("The read was given up")
        // Up to one byte past the limit: the byte that shows there is more.
        val want = minOf(buffer.size.toLong(), limit + 1 - total).toInt()
        val n = input.read(buffer, 0, want)
        if (n < 0) return out.toByteArray()
        progress()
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
    stopped: () -> Boolean = { false },
    progress: () -> Unit = {},
): Long {
    val buffer = ByteArray(READ_CHUNK)
    var total = 0L
    while (total <= limit) {
        if (stopped()) throw CancellationException("The read was given up")
        val n = input.read(buffer, 0, minOf(buffer.size.toLong(), limit + 1 - total).toInt())
        if (n < 0) break
        progress()
        total += n
    }
    return total
}

/** The name of a picked file whose provider gives none. */
private const val FALLBACK_NAME = "attachment"

private const val READ_CHUNK = 64 * 1024

/** The most of a link's path shown as the name of a file refused without opening it. */
private const val MAX_UNOPENED_NAME = 100
