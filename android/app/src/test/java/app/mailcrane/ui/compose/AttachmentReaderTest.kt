package app.mailcrane.ui.compose

import android.Manifest
import android.app.Application
import android.content.ContentProvider
import android.content.ContentValues
import android.content.pm.ApplicationInfo
import android.content.pm.ProviderInfo
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.os.Process
import android.provider.OpenableColumns
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.io.InputStream
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.function.Supplier

/**
 * #1315: every picked file is either read in or refused with its reason, and a file over the limit is never read
 * past [MAX_ATTACHMENT_BYTES] + 1 bytes, whatever size its provider reports.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which this test doesn't need.
@Config(sdk = [35], application = Application::class)
class AttachmentReaderTest {
    private val app = ApplicationProvider.getApplicationContext<Application>()

    /** A documents provider: each path's name and reported size; `throws` fails every query. */
    class FakeFiles : ContentProvider() {
        override fun onCreate() = true

        override fun query(
            uri: Uri,
            projection: Array<out String>?,
            selection: String?,
            selectionArgs: Array<out String>?,
            sortOrder: String?,
        ): Cursor {
            val (name, size) = META[uri.lastPathSegment] ?: throw SecurityException("no access")
            return MatrixCursor(arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)).apply {
                addRow(arrayOf<Any?>(name, size))
            }
        }

        override fun getType(uri: Uri) = "application/octet-stream"

        override fun insert(
            uri: Uri,
            values: ContentValues?,
        ): Uri? = null

        override fun delete(
            uri: Uri,
            selection: String?,
            selectionArgs: Array<out String>?,
        ) = 0

        override fun update(
            uri: Uri,
            values: ContentValues?,
            selection: String?,
            selectionArgs: Array<out String>?,
        ) = 0
    }

    /** Counts what is read from it, and holds [length] bytes, or never ends when null. */
    private class CountingStream(
        private val length: Long?,
    ) : InputStream() {
        var read = 0L

        override fun read(): Int {
            if (length != null && read >= length) return -1
            read++
            return 7
        }

        override fun read(
            b: ByteArray,
            off: Int,
            len: Int,
        ): Int {
            if (len == 0) return 0
            val left = length?.let { it - read } ?: Long.MAX_VALUE
            if (left <= 0) return -1
            val n = minOf(len.toLong(), left).toInt()
            read += n
            return n
        }
    }

    private fun uri(path: String) = Uri.parse("content://$AUTHORITY/$path")

    private fun serve(
        path: String,
        stream: () -> InputStream?,
    ) = shadowOf(app.contentResolver).registerInputStreamSupplier(uri(path), Supplier { stream() })

    @Before
    fun registerProvider() {
        Robolectric.buildContentProvider(FakeFiles::class.java).create(AUTHORITY)
    }

    @Test
    fun aFileOfExactlyTheLimitIsReadInAndOneByteMoreIsRefused() =
        runTest {
            serve("exact") { CountingStream(MAX_ATTACHMENT_BYTES) }
            val over = CountingStream(MAX_ATTACHMENT_BYTES + 1)
            serve("over") { over }
            // Each in a pick of its own: in one pick, the exact one would leave no budget for the other.
            val picked = readAttachments(app, listOf(uri("exact")))
            assertEquals(listOf("exact.bin"), picked.files.map { it.filename })
            assertEquals(emptyList<RefusedFile>(), picked.refused)
            assertEquals(
                MAX_ATTACHMENT_BYTES.toInt(),
                picked.files
                    .single()
                    .bytes.size,
            )
            // Reported as exactly the limit, so the size it really has isn't known.
            val overPick = readAttachments(app, listOf(uri("over")))
            assertEquals(0, overPick.files.size)
            assertEquals(listOf(RefusedFile("over.bin", RefusedReason.TOO_LARGE, null)), overPick.refused)
        }

    @Test
    fun aSixtyMegabyteFileWithNoReportedSizeIsRefusedAfterTheLimitPlusOneByte() =
        runTest {
            val huge = CountingStream(60_000_000)
            serve("huge") { huge }
            val picked = readAttachments(app, listOf(uri("huge")))
            assertEquals(emptyList<Any>(), picked.files)
            assertEquals(listOf(RefusedFile("huge.bin", RefusedReason.TOO_LARGE, null)), picked.refused)
            assertEquals(MAX_ATTACHMENT_BYTES + 1, huge.read)
        }

    @Test
    fun aFileReportedOverTheLimitIsRefusedWithItsSizeWithoutBeingRead() =
        runTest {
            val reported = CountingStream(60_000_000)
            serve("reported") { reported }
            val picked = readAttachments(app, listOf(uri("reported")))
            assertEquals(listOf(RefusedFile("reported.bin", RefusedReason.TOO_LARGE, 60_000_000)), picked.refused)
            assertEquals(0L, reported.read)
        }

    @Test
    fun aProviderThatUnderstatesTheSizeOrStreamsForeverIsStillStoppedAtTheLimit() =
        runTest {
            val endless = CountingStream(null)
            serve("liar") { endless }
            val picked = readAttachments(app, listOf(uri("liar")))
            assertEquals(listOf(RefusedFile("liar.bin", RefusedReason.TOO_LARGE, null)), picked.refused)
            assertEquals(MAX_ATTACHMENT_BYTES + 1, endless.read)
        }

    @Test
    fun filesThatCantBeReadAreNamedNotDropped() =
        runTest {
            serve("fails") { throw IllegalStateException("provider crashed") }
            serve("nostream") { null }
            serve("noaccess") { CountingStream(3) }
            val picked = readAttachments(app, listOf(uri("fails"), uri("nostream"), uri("noaccess")))
            assertEquals(emptyList<Any>(), picked.files)
            assertEquals(
                listOf(
                    RefusedFile("fails.bin", RefusedReason.UNREADABLE),
                    RefusedFile("nostream.bin", RefusedReason.UNREADABLE),
                    // The query itself failed, so not even the name is known.
                    RefusedFile("attachment", RefusedReason.UNREADABLE),
                ),
                picked.refused,
            )
        }

    // #2564: a provider's name with a lone surrogate would throw in UniFFI's UTF-8 encoder; it's shown as U+FFFD.
    @Test
    fun aNameWithALoneSurrogateIsReadInWithAReplacementCharacter() =
        runTest {
            serve("broken") { CountingStream(4) }
            val picked = readAttachments(app, listOf(uri("broken")))
            assertEquals(listOf("re\uFFFDport.pdf"), picked.files.map { it.filename })
        }

    @Test
    fun aMixedPickKeepsTheFilesThatFitAndAnEmptyNameFallsBack() =
        runTest {
            serve("small") { CountingStream(23) }
            serve("unnamed") { CountingStream(5) }
            serve("reported") { CountingStream(60_000_000) }
            val picked = readAttachments(app, listOf(uri("small"), uri("reported"), uri("unnamed")))
            assertEquals(listOf("small.bin", "attachment"), picked.files.map { it.filename })
            assertEquals(listOf(RefusedFile("reported.bin", RefusedReason.TOO_LARGE, 60_000_000)), picked.refused)
        }

    @Test
    fun onlyWhatFitsBesideTheFilesAlreadyAttachedIsReadIn() =
        runTest {
            // #1315 review: a pick of several large files never holds more than the limit in memory.
            val small = CountingStream(23)
            serve("small") { small }
            serve("unnamed") { CountingStream(5) }
            serve("exact") { CountingStream(MAX_ATTACHMENT_BYTES) }
            val picked = readAttachments(app, listOf(uri("small"), uri("unnamed")), budget = 25)
            assertEquals(listOf("small.bin"), picked.files.map { it.filename })
            // No size reported: counted, not kept, to say how large it is.
            assertEquals(listOf(RefusedFile("attachment", RefusedReason.TOO_LARGE, 5)), picked.refused)
            val full = readAttachments(app, listOf(uri("exact"), uri("small")))
            assertEquals(listOf("exact.bin"), full.files.map { it.filename })
            assertEquals(listOf(RefusedFile("small.bin", RefusedReason.TOO_LARGE, 23)), full.refused)
        }

    @Test
    fun aCancelledPickIsEmpty() =
        runTest {
            assertEquals(PickedFiles(emptyList(), emptyList()), readAttachments(app, emptyList()))
        }

    /** A provider that fails the test if anything is asked of it (#1341): a refused link is never opened. */
    class MustNotOpen : ContentProvider() {
        override fun onCreate() = true

        override fun query(
            uri: Uri,
            projection: Array<out String>?,
            selection: String?,
            selectionArgs: Array<out String>?,
            sortOrder: String?,
        ): Cursor = throw AssertionError("queried $uri")

        override fun openFile(
            uri: Uri,
            mode: String,
        ): ParcelFileDescriptor = throw AssertionError("opened $uri")

        override fun getType(uri: Uri) = "application/octet-stream"

        override fun insert(
            uri: Uri,
            values: ContentValues?,
        ): Uri? = null

        override fun delete(
            uri: Uri,
            selection: String?,
            selectionArgs: Array<out String>?,
        ) = 0

        override fun update(
            uri: Uri,
            values: ContentValues?,
            selection: String?,
            selectionArgs: Array<out String>?,
        ) = 0
    }

    /** Declares [authority] as a provider of [packageName], as an installed app's manifest would. */
    private fun declareProvider(
        authority: String,
        packageName: String,
        uid: Int = 10_999,
        readPermission: String? = null,
    ) {
        val info =
            ProviderInfo().apply {
                this.authority = authority
                this.packageName = packageName
                name = "$packageName.Files"
                exported = true
                this.readPermission = readPermission
                applicationInfo =
                    ApplicationInfo().apply {
                        this.packageName = packageName
                        this.uid = uid
                    }
            }
        shadowOf(app.packageManager).addOrUpdateProvider(info)
    }

    @Test
    fun aLinkToThisAppsOwnFilesIsRefusedWithoutBeingOpened() =
        runTest {
            Robolectric.buildContentProvider(MustNotOpen::class.java).create(OWN)
            declareProvider(OWN, app.packageName)
            val own = Uri.parse("content://$OWN/attachments/x")
            // The same with a user prefix, which the system strips.
            val prefixed = Uri.parse("content://0@$OWN/attachments/y")
            val picked = readAttachments(app, listOf(own, prefixed))
            assertEquals(emptyList<Any>(), picked.files)
            assertEquals(
                listOf(RefusedFile("x", RefusedReason.NOT_ALLOWED), RefusedFile("y", RefusedReason.NOT_ALLOWED)),
                picked.refused,
            )
        }

    @Test
    fun aProviderOfAnotherPackageInThisAppsUidIsRefusedToo() =
        runTest {
            Robolectric.buildContentProvider(MustNotOpen::class.java).create(SHARED_UID)
            declareProvider(SHARED_UID, "org.example.shareduid", uid = Process.myUid())
            val picked = readAttachments(app, listOf(Uri.parse("content://$SHARED_UID/z")))
            assertEquals(listOf(RefusedFile("z", RefusedReason.NOT_ALLOWED)), picked.refused)
        }

    @Test
    fun filesPickedInComposeHaveNoFiftyFileLimit() =
        runTest {
            // #1341 review: the limit is a share's; the Attach button's picks only have the size limit.
            serve("small") { CountingStream(1) }
            val picked = readAttachments(app, List(MAX_SHARED_FILES + 1) { uri("small") })
            assertEquals(MAX_SHARED_FILES + 1, picked.files.size)
            assertEquals(emptyList<RefusedFile>(), picked.refused)
        }

    @Test
    fun aProviderGuardedByAPermissionThisAppHoldsIsRefusedWithoutBeingOpened() =
        runTest {
            // #1341 review: a sender with no access to the contacts must not have Mailcrane attach them, as Mailcrane
            // holds READ_CONTACTS.
            Robolectric.buildContentProvider(MustNotOpen::class.java).create(GUARDED)
            declareProvider(GUARDED, "org.example.contacts", readPermission = Manifest.permission.READ_CONTACTS)
            shadowOf(app).grantPermissions(Manifest.permission.READ_CONTACTS)
            val picked = readAttachments(app, listOf(Uri.parse("content://$GUARDED/as_multi_vcard/k")), shared = true)
            assertEquals(listOf(RefusedFile("k", RefusedReason.NOT_ALLOWED)), picked.refused)
        }

    @Test
    fun aProviderGuardedByAPermissionThisAppLacksIsRead() =
        runTest {
            // Its reads need the sender's grant, as the Files app's do.
            declareProvider(AUTHORITY, "org.example.files", readPermission = "org.example.files.READ")
            serve("small") { CountingStream(23) }
            val picked = readAttachments(app, listOf(uri("small")), shared = true)
            assertEquals(listOf("small.bin"), picked.files.map { it.filename })
        }

    @Test
    fun aShareWithoutAGrantReadsNothing() =
        runTest {
            // #1341 review: a provider also lets in a URI grant Mailcrane already holds (from an earlier Attach pick),
            // even one with no read permission in its manifest (MediaProvider checks in code), so a share that didn't
            // grant its links itself attaches none of them.
            declareProvider(AUTHORITY, "org.example.files")
            val opened = CountingStream(23)
            serve("small") { opened }
            Robolectric.buildContentProvider(MustNotOpen::class.java).create(DOCS)
            declareProvider(DOCS, "org.example.docs", readPermission = "org.example.docs.READ")
            val picked =
                readAttachments(
                    app,
                    listOf(
                        uri("small"),
                        Uri.parse("content://$DOCS/picked"),
                        Uri.parse("content://$OWN_UNUSED/hidden"),
                    ),
                    shared = true,
                    granted = false,
                )
            assertEquals(emptyList<Any>(), picked.files)
            assertEquals(
                listOf("small", "picked", "hidden").map { RefusedFile(it, RefusedReason.NOT_ALLOWED) },
                picked.refused,
            )
            assertEquals("never opened", 0L, opened.read)
        }

    @Test
    fun aSharedReadThatNeverEndsIsGivenUpAfterTheTimeout() =
        runBlocking {
            // #1341 review: a provider that never answers kept Send off until Compose closed. What was read by then
            // is kept; the file still being read, and every one after it, is refused.
            val release = CountDownLatch(1)
            serve("small") { CountingStream(23) }
            serve("liar") {
                object : InputStream() {
                    override fun read(): Int {
                        release.await()
                        return -1
                    }
                }
            }
            try {
                val picked =
                    readSharedFiles(
                        app,
                        listOf(uri("small"), uri("liar"), uri("exact")),
                        MAX_ATTACHMENT_BYTES,
                        granted = true,
                        timeoutMillis = 500,
                    )
                assertEquals(listOf("small.bin"), picked.files.map { it.filename })
                assertEquals(
                    listOf("liar", "exact").map { RefusedFile(it, RefusedReason.TIMED_OUT) },
                    picked.refused,
                )
            } finally {
                release.countDown()
            }
        }

    @Test
    fun aSharedReadInTimeIsKept() =
        runBlocking {
            serve("small") { CountingStream(23) }
            val picked = readSharedFiles(app, listOf(uri("small")), MAX_ATTACHMENT_BYTES, granted = true)
            assertEquals(listOf("small.bin"), picked.files.map { it.filename })
        }

    @Test
    fun aPickedReadThatNeverEndsIsGivenUpAfterTheTimeout() =
        runBlocking {
            // #1960: a provider that never answers can't keep Send off for a pick either.
            val release = CountDownLatch(1)
            serve("small") { CountingStream(23) }
            serve("liar") {
                object : InputStream() {
                    override fun read(): Int {
                        release.await()
                        return -1
                    }
                }
            }
            try {
                val picked =
                    readPickedFiles(
                        app,
                        listOf(uri("small"), uri("liar"), uri("exact")),
                        MAX_ATTACHMENT_BYTES,
                        timeoutMillis = 500,
                    )
                assertEquals(listOf("small.bin"), picked.files.map { it.filename })
                assertEquals(
                    listOf("liar", "exact").map { RefusedFile(it, RefusedReason.TIMED_OUT) },
                    picked.refused,
                )
            } finally {
                release.countDown()
            }
        }

    /** Delivers [chunks] chunks of [size] bytes, [gapMillis] apart, then ends (a slow but steady provider). */
    private class SlowStream(
        private val chunks: Int,
        private val gapMillis: Long,
        private val size: Int = 10,
    ) : InputStream() {
        private var sent = 0

        override fun read() = throw UnsupportedOperationException()

        override fun read(
            b: ByteArray,
            off: Int,
            len: Int,
        ): Int {
            if (sent >= chunks) return -1
            Thread.sleep(gapMillis)
            sent++
            b.fill(5, off, off + size)
            return size
        }
    }

    @Test
    fun aPickThatKeepsDeliveringIsAttachedInFullBeyondTheStallTimeout() =
        runBlocking {
            // #2028: 10 chunks 120 ms apart take over 1.2 s, more than the 1 s stall timeout, yet no gap reaches it.
            serve("slow") { SlowStream(chunks = 10, gapMillis = 120) }
            val picked = readPickedFiles(app, listOf(uri("slow")), MAX_ATTACHMENT_BYTES, timeoutMillis = 1000)
            assertEquals(emptyList<RefusedFile>(), picked.refused)
            val bytes = picked.files.single().bytes
            assertEquals(100, bytes.size)
            assertTrue(bytes.all { it == 5.toByte() })
        }

    @Test
    fun manyFilesTogetherSlowerThanTheStallTimeoutAreAllAttached() =
        runBlocking {
            // #2028: 10 files of 150 ms each, 1.5 s together, with a 1 s stall timeout: one budget no longer covers all.
            serve("slow") { SlowStream(chunks = 1, gapMillis = 150) }
            val picked = readPickedFiles(app, List(10) { uri("slow") }, MAX_ATTACHMENT_BYTES, timeoutMillis = 1000)
            assertEquals(emptyList<RefusedFile>(), picked.refused)
            assertEquals(10, picked.files.size)
        }

    @Test
    fun aPickThatStallsMidFileLeavesOutThatFileAndTheRestAsTimedOut() =
        runBlocking {
            // #2028: the first file is read, the second sends bytes and then stops, the third was never reached.
            val release = CountDownLatch(1)
            serve("small") { CountingStream(23) }
            serve("stalls") {
                object : InputStream() {
                    private var sent = false

                    override fun read(): Int = throw UnsupportedOperationException()

                    override fun read(
                        b: ByteArray,
                        off: Int,
                        len: Int,
                    ): Int {
                        if (!sent) {
                            sent = true
                            return 5
                        }
                        release.await()
                        return -1
                    }
                }
            }
            try {
                val picked =
                    readPickedFiles(
                        app,
                        listOf(uri("small"), uri("stalls"), uri("exact")),
                        MAX_ATTACHMENT_BYTES,
                        timeoutMillis = 300,
                    )
                assertEquals(listOf("small.bin"), picked.files.map { it.filename })
                assertEquals(
                    listOf("stalls", "exact").map { RefusedFile(it, RefusedReason.TIMED_OUT) },
                    picked.refused,
                )
            } finally {
                release.countDown()
            }
        }

    @Test
    fun aTrickleThatNeverStallsIsStillGivenUpAtTheCeiling() =
        runBlocking {
            // #2028: a byte at a time, each well inside the stall timeout, can't keep Send off for ever.
            serve("trickle") { SlowStream(chunks = 1000, gapMillis = 50, size = 1) }
            val picked =
                readPickedFiles(
                    app,
                    listOf(uri("trickle")),
                    MAX_ATTACHMENT_BYTES,
                    timeoutMillis = 400,
                    ceilingMillis = 600,
                )
            assertEquals(emptyList<Any>(), picked.files)
            assertEquals(listOf(RefusedFile("trickle", RefusedReason.TIMED_OUT)), picked.refused)
        }

    @Test
    fun aCancelledReadStopsWithinAChunkAndClosesTheStream() =
        runBlocking {
            // #1960 review: a pick during a read restarts it; the old read stopped only between files, so it went
            // on downloading the file it was in, beside the new read of the same file.
            val reads = AtomicInteger()
            val readsAtCancel = AtomicInteger(-1)
            val closed = CountDownLatch(1)
            val readsAtClose = AtomicInteger(-1)
            // No reported size, as a cloud file being downloaded.
            serve("huge") {
                object : InputStream() {
                    override fun read(): Int = 7

                    override fun read(
                        b: ByteArray,
                        off: Int,
                        len: Int,
                    ): Int {
                        Thread.sleep(5)
                        reads.incrementAndGet()
                        return len
                    }

                    override fun close() {
                        readsAtClose.compareAndSet(-1, reads.get())
                        closed.countDown()
                    }
                }
            }
            val read = async(Dispatchers.Default) { readPickedFiles(app, listOf(uri("huge")), MAX_ATTACHMENT_BYTES) }
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
            while (reads.get() < 3) {
                assertTrue("the read started", System.nanoTime() < deadline)
                Thread.sleep(1)
            }
            readsAtCancel.set(reads.get())
            read.cancel()
            assertTrue("closed", closed.await(5, TimeUnit.SECONDS))
            assertTrue(
                "read ${readsAtClose.get()} chunks, ${readsAtCancel.get()} by the cancel",
                // The read in flight ends, and the cancel reaches the detached read a step or two later (more on a
                // loaded CI runner): a few chunks at most, never the rest of the file.
                readsAtClose.get() - readsAtCancel.get() <= 5,
            )
        }

    @Test
    fun readAtMostStopsOnceTheReadIsGivenUp() {
        val endless = CountingStream(null)
        var chunks = 0
        assertThrows(CancellationException::class.java) {
            readAtMost(endless, MAX_ATTACHMENT_BYTES, stopped = { ++chunks > 2 })
        }
        assertTrue("read ${endless.read} bytes", endless.read <= 2L * 64 * 1024)
    }

    @Test
    fun aPickHasNoShareFileCountCap() =
        runBlocking {
            // #1960: the picker's own links, so a share's 50-file cap doesn't apply; only the size limit does.
            serve("small") { CountingStream(23) }
            val picked = readPickedFiles(app, List(MAX_SHARED_FILES + 1) { uri("small") }, MAX_ATTACHMENT_BYTES)
            assertEquals(MAX_SHARED_FILES + 1, picked.files.size)
            assertTrue(picked.refused.isEmpty())
        }

    @Test
    fun anotherAppsProviderIsRead() =
        runTest {
            declareProvider(AUTHORITY, "org.example.files")
            serve("small") { CountingStream(23) }
            val picked = readAttachments(app, listOf(uri("small")))
            assertEquals(listOf("small.bin"), picked.files.map { it.filename })
        }

    @Test
    fun fileLinksAndOtherSchemesAreRefusedWithoutBeingOpened() =
        runTest {
            val picked =
                readAttachments(
                    app,
                    listOf(
                        Uri.parse("file:///data/data/${app.packageName}/databases/mail.db"),
                        Uri.parse("file:///sdcard/x.pdf"),
                        Uri.parse("android.resource://${app.packageName}/raw/r"),
                        Uri.parse("http://example.org/a.pdf"),
                        Uri.parse("noscheme"),
                    ),
                )
            assertEquals(emptyList<Any>(), picked.files)
            assertEquals(
                listOf("mail.db", "x.pdf", "r", "a.pdf", "noscheme"),
                picked.refused.map { it.name },
            )
            assertTrue(picked.refused.all { it.reason == RefusedReason.NOT_ALLOWED })
        }

    @Test
    fun aFilePastTheFiftiethIsRefusedWithoutBeingOpened() =
        runTest {
            serve("small") { CountingStream(1) }
            val uris = List(MAX_SHARED_FILES) { uri("small") } + Uri.parse("content://$OWN_UNUSED/the51st")
            val picked = readAttachments(app, uris, shared = true)
            assertEquals(MAX_SHARED_FILES, picked.files.size)
            assertEquals(listOf(RefusedFile("the51st", RefusedReason.TOO_MANY)), picked.refused)
        }

    @Test
    fun readAtMostReadsNoMoreThanOneBytePastTheLimit() {
        val atLimit = CountingStream(10)
        assertEquals(10, readAtMost(atLimit, 10)?.size)
        val endless = CountingStream(null)
        assertNull(readAtMost(endless, 10))
        assertEquals(11L, endless.read)
        assertTrue(readAtMost(CountingStream(0), 10)?.isEmpty() == true)
    }

    private companion object {
        const val AUTHORITY = "app.mailcrane.test.files"

        /** A provider of this app's own package (#1341). */
        const val OWN = "app.mailcrane.test.own"

        /** A provider of another package sharing this app's uid (#1341). */
        const val SHARED_UID = "org.example.shareduid.files"

        /** Never registered: a file past the limit is refused before anything resolves it. */
        const val OWN_UNUSED = "org.example.unused"
        const val GUARDED = "org.example.contacts"
        const val DOCS = "org.example.docs"

        /** Each path's display name and reported size; a path not here fails its query. */
        val META: Map<String, Pair<String?, Long?>> =
            mapOf(
                "exact" to ("exact.bin" to MAX_ATTACHMENT_BYTES),
                "over" to ("over.bin" to MAX_ATTACHMENT_BYTES),
                "huge" to ("huge.bin" to null),
                "reported" to ("reported.bin" to 60_000_000L),
                "liar" to ("liar.bin" to 10L),
                "fails" to ("fails.bin" to 10L),
                "nostream" to ("nostream.bin" to null),
                "small" to ("small.bin" to 23L),
                "broken" to ("re\uD800port.pdf" to 4L),
                "unnamed" to ("" to -1L),
                "slow" to ("slow.bin" to null),
                "stalls" to ("stalls.bin" to null),
                "trickle" to ("trickle.bin" to null),
            )
    }
}
