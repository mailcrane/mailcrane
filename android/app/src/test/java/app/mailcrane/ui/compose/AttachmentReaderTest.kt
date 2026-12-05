package app.mailcrane.ui.compose

import android.app.Application
import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.provider.OpenableColumns
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.io.InputStream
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
            assertEquals(emptyList<ComposeAttachment>(), overPick.files)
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
                "unnamed" to ("" to -1L),
            )
    }
}
