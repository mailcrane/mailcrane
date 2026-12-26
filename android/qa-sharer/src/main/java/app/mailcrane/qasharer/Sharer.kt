package app.mailcrane.qasharer

import android.app.Activity
import android.content.ClipData
import android.content.ClipDescription
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Intent
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.Bundle
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.util.Log
import java.io.File
import java.io.FileNotFoundException
import java.io.OutputStream
import java.security.MessageDigest

/*
 * The QA sharer (#3070, docs/decisions/0017-qa-sharer-app.md). `am` can put only strings in an extra, and the app
 * reads a share's EXTRA_STREAM as an ArrayList<Uri>, so a share of several files can't be sent from adb. This helper
 * is a separate app, with its own UID, so the debug app treats its links as another app's: it checks the read grant
 * and opens them through the system, as for a real share. `scripts/fleet/qa/share.ps1 -Links N` starts
 * [SendActivity] with a few numbers; it builds the links to [FilesProvider] and shares them to app.mailcrane.debug.
 */

/** What one run shares: [count] links, the first [long] of them over 1,024 characters, then [nulls] nulls. */
data class ShareRequest(
    val count: Int,
    val long: Int,
    val nulls: Int,
    val bytes: Int,
    val stallMs: Int,
    val grant: Boolean,
)

sealed interface Parsed {
    data class Ok(
        val request: ShareRequest,
    ) : Parsed

    data class Refused(
        val why: String,
    ) : Parsed
}

object Sharer {
    const val TAG = "QaSharer"

    /** The only app this one shares to. */
    const val TARGET = "app.mailcrane.debug"

    const val AUTHORITY = "app.mailcrane.qasharer.files"

    /**
     * The links one share carries at most. The intent holds each link twice (the list and the ClipData), and a long
     * link is about 1,200 characters, so the caps keep a share under about 250 KB, far below the 1 MB Binder buffer.
     */
    const val MAX_LINKS = 200

    /** Links padded past 1,024 characters, at most. */
    const val MAX_LONG = 20

    /** Null entries added after the links, at most. */
    const val MAX_NULLS = 20

    /** Bytes in each file, at most: a little over the app's 35 MB attachment limit, to check the refusal. */
    const val MAX_BYTES = 40_000_000

    /** How long the provider waits before it hands each file over, at most: past the app's 2-minute read limit. */
    const val MAX_STALL_MS = 180_000

    /** The padding that makes a long link: with the rest of the link it's over the app's 1,024 characters. */
    const val LONG_PAD = 1_100

    const val KEY_COUNT = "count"
    const val KEY_LONG = "long"
    const val KEY_NULLS = "nulls"
    const val KEY_BYTES = "bytes"
    const val KEY_STALL_MS = "stall_ms"
    const val KEY_GRANT = "grant"
    private val KEYS = setOf(KEY_COUNT, KEY_LONG, KEY_NULLS, KEY_BYTES, KEY_STALL_MS, KEY_GRANT)

    private const val DEFAULT_BYTES = 1_024

    /** The extras of [intent] by name, or null when they can't be read (a bundle that fails to unparcel). */
    fun extrasOf(intent: Intent?): Map<String, Any?>? =
        try {
            val extras = intent?.extras ?: return emptyMap()
            @Suppress("DEPRECATION")
            extras.keySet().associateWith { extras.get(it) }
        } catch (_: RuntimeException) {
            null
        }

    /**
     * The request [extras] ask for, every value checked: `count` (an Int, 1 to [MAX_LINKS]) is needed; `long` (0 to
     * [MAX_LONG], at most count), `nulls` (0 to [MAX_NULLS]), `bytes` (0 to [MAX_BYTES], default 1,024),
     * `stall_ms` (0 to [MAX_STALL_MS]) and `grant` (a Boolean, default true) may be given. A wrong type, a value out
     * of bounds or any other extra refuses the whole run.
     */
    fun parse(extras: Map<String, Any?>?): Parsed {
        extras ?: return Parsed.Refused("the extras could not be read")
        val unknown = extras.keys - KEYS
        if (unknown.isNotEmpty()) return Parsed.Refused("unknown extra(s): ${unknown.sorted().joinToString()}")
        val refused = { key: String, min: Int, max: Int -> Parsed.Refused("$key must be an Int from $min to $max") }
        val count = intExtra(extras, KEY_COUNT, 1, MAX_LINKS, null) ?: return refused(KEY_COUNT, 1, MAX_LINKS)
        val maxLong = minOf(MAX_LONG, count)
        val long = intExtra(extras, KEY_LONG, 0, maxLong, 0) ?: return refused(KEY_LONG, 0, maxLong)
        val nulls = intExtra(extras, KEY_NULLS, 0, MAX_NULLS, 0) ?: return refused(KEY_NULLS, 0, MAX_NULLS)
        val bytes = intExtra(extras, KEY_BYTES, 0, MAX_BYTES, DEFAULT_BYTES) ?: return refused(KEY_BYTES, 0, MAX_BYTES)
        val stall = intExtra(extras, KEY_STALL_MS, 0, MAX_STALL_MS, 0) ?: return refused(KEY_STALL_MS, 0, MAX_STALL_MS)
        val grant =
            when {
                !extras.containsKey(KEY_GRANT) -> true
                else -> extras[KEY_GRANT] as? Boolean ?: return Parsed.Refused("grant must be a Boolean")
            }
        return Parsed.Ok(ShareRequest(count, long, nulls, bytes, stall, grant))
    }

    /** [key]'s Int in [min]..[max], [default] when it isn't given, or null when it's another type or out of bounds. */
    private fun intExtra(
        extras: Map<String, Any?>,
        key: String,
        min: Int,
        max: Int,
        default: Int?,
    ): Int? {
        if (!extras.containsKey(key)) return default
        return (extras[key] as? Int)?.takeIf { it in min..max }
    }

    /** Link [index] (from 1) of [request]: the file's size, stall and name are in it, for [FilesProvider]. */
    fun link(
        request: ShareRequest,
        index: Int,
    ): Uri {
        val b =
            Uri
                .Builder()
                .scheme("content")
                .authority(AUTHORITY)
                .appendPath("f")
                .appendPath(index.toString())
                .appendPath("qa-share-$index.txt")
                .appendQueryParameter("bytes", request.bytes.toString())
                .appendQueryParameter("stall", request.stallMs.toString())
        if (index <= request.long) b.appendQueryParameter("pad", "a".repeat(LONG_PAD))
        return b.build()
    }

    /**
     * The share [request] makes, to the debug app only. With grant, the ClipData holds every link and the read grant
     * is set, as a sharing app does. Without, a ClipData of plain text is set and no grant: that also stops the system
     * copying the links into a ClipData of its own and granting them (Intent.migrateExtraStreamToClipData).
     */
    fun shareIntent(request: ShareRequest): Intent {
        val links = (1..request.count).map { link(request, it) }
        val list = ArrayList<Uri?>(links)
        repeat(request.nulls) { list.add(null) }
        val intent =
            Intent(Intent.ACTION_SEND_MULTIPLE)
                .setPackage(TARGET)
                .setType(ClipDescription.MIMETYPE_TEXT_PLAIN)
                .putParcelableArrayListExtra(Intent.EXTRA_STREAM, list)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (request.grant) {
            val clip = ClipData("qa-share", arrayOf(ClipDescription.MIMETYPE_TEXT_PLAIN), ClipData.Item(links.first()))
            links.drop(1).forEach { clip.addItem(ClipData.Item(it)) }
            intent.clipData = clip
            intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        } else {
            intent.clipData = ClipData.newPlainText("qa-share", "no grant")
        }
        return intent
    }

    /** A name longer than this is shown in a file's first line by its hash only. */
    private const val MAX_SHOWN_NAME = 64

    private val FILLER = "qa-share 0123456789 abcdefghijklmnopqrstuvwxyz\n".toByteArray()

    /** 16 hex digits of the SHA-256 of [name]: unique per link name, and safe as part of a file name. */
    fun nameHash(name: String): String =
        MessageDigest
            .getInstance("SHA-256")
            .digest(name.toByteArray())
            .take(8)
            .joinToString("") { "%02x".format(it) }

    /**
     * Writes the contents of the file called [name], exactly [bytes] bytes, to [out] (#3098): a first line of
     * [nameHash] and the name (a name over 64 characters is left out), then a line of filler repeated. Two links of
     * one share have different names, so from 16 bytes their contents differ, and the app attaches each (it drops a
     * second file with the same contents, #1442); under 16 bytes they differ only as far as the hash's first digits
     * do, and 0 bytes is empty for every name. The same name and size always give the same contents.
     */
    fun writeContents(
        name: String,
        bytes: Int,
        out: OutputStream,
    ) {
        val shown = if (name.length <= MAX_SHOWN_NAME) " $name" else ""
        val first = "${nameHash(name)} qa-share file$shown\n".toByteArray()
        var left = bytes
        var line = first
        while (left > 0) {
            val n = minOf(left, line.size)
            out.write(line, 0, n)
            left -= n
            line = FILLER
        }
    }

    /** The size and stall [uri] asks for, checked again here, or null for any other link. */
    fun fileSpec(uri: Uri): Pair<Int, Int>? {
        if (uri.authority != AUTHORITY) return null
        val segments = uri.pathSegments
        if (segments.size != 3 || segments[0] != "f") return null
        val bytes = uri.getQueryParameter("bytes")?.toIntOrNull()?.takeIf { it in 0..MAX_BYTES } ?: return null
        val stall = uri.getQueryParameter("stall")?.toIntOrNull()?.takeIf { it in 0..MAX_STALL_MS } ?: return null
        return bytes to stall
    }
}

/**
 * Shares what [Sharer] builds from this intent's extras, and closes; shows nothing. Every outcome is logged under the
 * tag QaSharer, which is where QA looks: `am start` reports only that this activity started.
 */
class SendActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (savedInstanceState == null) {
            when (val parsed = Sharer.parse(Sharer.extrasOf(intent))) {
                is Parsed.Refused -> Log.w(Sharer.TAG, "refused: ${parsed.why}")
                is Parsed.Ok -> send(parsed.request)
            }
        }
        finish()
    }

    private fun send(r: ShareRequest) {
        val what = "${r.long} long, ${r.nulls} null, ${r.bytes} bytes, ${r.stallMs} ms, grant ${r.grant}"
        try {
            startActivity(Sharer.shareIntent(r))
            Log.i(Sharer.TAG, "sent ${r.count} links ($what)")
        } catch (e: RuntimeException) {
            // Not installed, not visible, or a share too big for Binder: logged, never a crash.
            Log.e(Sharer.TAG, "could not send ${r.count} links ($what): $e")
        }
    }
}

/**
 * The files the links name: `bytes` bytes of text each, after waiting `stall` milliseconds. Not exported; the
 * share's grant lets the app read them. Read only; any other link is not found.
 */
class FilesProvider : ContentProvider() {
    /** Held from choosing a cached file to opening it, so no eviction runs in between (#3098 self-review). */
    private val cache = Any()

    override fun onCreate(): Boolean {
        // No open runs yet: a temp file here was left by a process that died while writing it.
        File(checkNotNull(context).cacheDir, "qa-share")
            .listFiles()
            .orEmpty()
            .filter { it.name.endsWith(".tmp") }
            .forEach { it.delete() }
        return true
    }

    override fun query(
        uri: Uri,
        projection: Array<out String>?,
        selection: String?,
        selectionArgs: Array<out String>?,
        sortOrder: String?,
    ): Cursor? {
        val (bytes, _) = Sharer.fileSpec(uri) ?: return null
        val columns = projection ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        val row =
            columns.map {
                when (it) {
                    OpenableColumns.DISPLAY_NAME -> uri.lastPathSegment
                    OpenableColumns.SIZE -> bytes.toLong()
                    else -> null
                }
            }
        return MatrixCursor(columns).apply { addRow(row) }
    }

    override fun getType(uri: Uri): String? = Sharer.fileSpec(uri)?.let { ClipDescription.MIMETYPE_TEXT_PLAIN }

    override fun openFile(
        uri: Uri,
        mode: String,
    ): ParcelFileDescriptor {
        if (mode != "r") throw FileNotFoundException("read only")
        val (bytes, stall) = Sharer.fileSpec(uri) ?: throw FileNotFoundException("not a QA share link")
        if (stall > 0) Thread.sleep(stall.toLong())
        val name = uri.lastPathSegment.orEmpty()
        return synchronized(cache) {
            ParcelFileDescriptor.open(fileOf(name, bytes), ParcelFileDescriptor.MODE_READ_ONLY)
        }
    }

    /**
     * The cached file of link [name] at [bytes] bytes ([Sharer.writeContents]), made once per name and size (written
     * aside, then renamed in) and named by the name's hash, never the name. Before a new one is made, the oldest go
     * until fewer than [Sharer.MAX_LINKS] are left and they hold at most [MAX_CACHE_BYTES] with it, so one share's
     * files fit and the cache never grows past that; a file the app still has open stays readable once deleted.
     * Called holding [cache] only, so a single file is written at a time.
     */
    private fun fileOf(
        name: String,
        bytes: Int,
    ): File {
        val dir = File(checkNotNull(context).cacheDir, "qa-share").apply { mkdirs() }
        val file = File(dir, "${Sharer.nameHash(name)}-$bytes.txt")
        if (file.isFile && file.length() == bytes.toLong()) {
            // Used again: the newest, so a share never loses its own files to the cap.
            file.setLastModified(System.currentTimeMillis())
            return file
        }
        makeRoom(dir, bytes.toLong())
        val tmp = File.createTempFile("qa-share", ".tmp", dir)
        try {
            tmp.outputStream().buffered().use { Sharer.writeContents(name, bytes, it) }
            if (!tmp.renameTo(file)) {
                file.delete()
                if (!tmp.renameTo(file)) throw FileNotFoundException("could not write the QA share file")
            }
        } finally {
            tmp.delete()
        }
        return file
    }

    /**
     * Deletes the least recently used cached files until another of [bytes] fits under both caps. Temp files are
     * not counted: the one being written is this open's own, and [onCreate] clears any a dead process left.
     */
    private fun makeRoom(
        dir: File,
        bytes: Long,
    ) {
        val files =
            dir
                .listFiles()
                .orEmpty()
                .filter { it.name.endsWith(".txt") }
                .sortedBy { it.lastModified() }
                .toMutableList()
        var total = files.sumOf { it.length() }
        while (files.isNotEmpty() && (files.size >= Sharer.MAX_LINKS || total + bytes > MAX_CACHE_BYTES)) {
            val oldest = files.removeAt(0)
            total -= oldest.length()
            oldest.delete()
        }
    }

    override fun insert(
        uri: Uri,
        values: ContentValues?,
    ): Uri? = null

    override fun delete(
        uri: Uri,
        selection: String?,
        selectionArgs: Array<out String>?,
    ): Int = 0

    override fun update(
        uri: Uri,
        values: ContentValues?,
        selection: String?,
        selectionArgs: Array<out String>?,
    ): Int = 0

    private companion object {
        /** What the cached files hold at most: 25 of the largest, on an emulator's disk. */
        const val MAX_CACHE_BYTES = 1_000_000_000L
    }
}
