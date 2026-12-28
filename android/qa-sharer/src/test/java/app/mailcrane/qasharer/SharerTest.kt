package app.mailcrane.qasharer

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.ActivityInfo
import android.net.Uri
import android.os.Parcel
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.io.FileNotFoundException

/** The QA sharer (#3070): the guard, the checks on every extra, the share it sends and the files it serves. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class SharerTest {
    private val context: Context = RuntimeEnvironment.getApplication()

    private fun ok(extras: Map<String, Any?>) = (Sharer.parse(extras) as Parsed.Ok).request

    private fun refused(extras: Map<String, Any?>?) = Sharer.parse(extras) is Parsed.Refused

    private fun start(intent: Intent) =
        Robolectric
            .buildActivity(SendActivity::class.java, intent.setClassName(context, SendActivity::class.java.name))
            .create()
            .get()

    @Suppress("DEPRECATION")
    private fun streams(sent: Intent): List<Uri?> = sent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM)!!

    @Test
    fun theActivityIsExportedOnlyToCallersHoldingDumpAndTheProviderIsNotExported() {
        assertEquals("app.mailcrane.qasharer", context.packageName)
        val pm = context.packageManager
        val send = pm.getActivityInfo(ComponentName(context, SendActivity::class.java), 0)
        assertTrue(send.exported)
        assertEquals("android.permission.DUMP", send.permission)
        assertTrue(send.flags and ActivityInfo.FLAG_EXCLUDE_FROM_RECENTS != 0)
        val provider = pm.getProviderInfo(ComponentName(context, FilesProvider::class.java), 0)
        assertFalse(provider.exported)
        assertTrue(provider.grantUriPermissions)
        assertEquals(Sharer.AUTHORITY, provider.authority)
    }

    @Test
    fun everyExtraIsCheckedAndAnythingOutOfBoundsRefusesTheRun() {
        assertEquals(ShareRequest(60, 0, 0, 1_024, 0, true), ok(mapOf("count" to 60)))
        assertEquals(
            ShareRequest(200, 20, 20, 40_000_000, 180_000, false),
            ok(
                mapOf(
                    "count" to 200,
                    "long" to 20,
                    "nulls" to 20,
                    "bytes" to 40_000_000,
                    "stall_ms" to 180_000,
                    "grant" to false,
                ),
            ),
        )
        assertEquals(ShareRequest(3, 3, 0, 0, 0, true), ok(mapOf("count" to 3, "long" to 3, "bytes" to 0)))
        val bad =
            listOf<Map<String, Any?>>(
                emptyMap(),
                mapOf("count" to 0),
                mapOf("count" to 201),
                mapOf("count" to -1),
                mapOf("count" to "60"),
                mapOf("count" to 60L),
                mapOf("count" to null),
                mapOf("count" to 3, "long" to 4),
                mapOf("count" to 100, "long" to 21),
                mapOf("count" to 3, "long" to -1),
                mapOf("count" to 3, "nulls" to 21),
                mapOf("count" to 3, "bytes" to 40_000_001),
                mapOf("count" to 3, "bytes" to -1),
                mapOf("count" to 3, "stall_ms" to 180_001),
                mapOf("count" to 3, "stall_ms" to -1),
                mapOf("count" to 3, "grant" to "false"),
                mapOf("count" to 3, "grant" to 0),
                mapOf("count" to 3, "Count" to 3),
                mapOf("count" to 3, "android.intent.extra.STREAM" to "x"),
            )
        for (extras in bad) assertTrue("refused: $extras", refused(extras))
        assertTrue(refused(null))
    }

    @Test
    fun itSharesARealUriListWithTheGrantToTheDebugAppOnly() {
        val activity = start(Intent().putExtra("count", 60).putExtra("long", 2).putExtra("nulls", 3))
        assertTrue(activity.isFinishing)
        val sent = shadowOf(activity).nextStartedActivity!!
        assertEquals(Intent.ACTION_SEND_MULTIPLE, sent.action)
        assertEquals("app.mailcrane.debug", sent.`package`)
        val links = streams(sent)
        assertEquals(63, links.size)
        assertEquals(3, links.count { it == null })
        assertTrue(links.filterNotNull().all { it.scheme == "content" && it.authority == Sharer.AUTHORITY })
        assertEquals(2, links.filterNotNull().count { it.toString().length > 1_024 })
        val clip = sent.clipData!!
        assertEquals(60, clip.itemCount)
        assertEquals(links.filterNotNull(), (0 until clip.itemCount).map { clip.getItemAt(it).uri })
        assertTrue(sent.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION != 0)
    }

    @Test
    fun withoutGrantTheShareCarriesNoGrantAndNoLinksInItsClipData() {
        val sent = shadowOf(start(Intent().putExtra("count", 2).putExtra("grant", false))).nextStartedActivity!!
        assertEquals(0, sent.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION)
        // A ClipData of its own, without the links, so the system doesn't copy them in and grant them.
        assertEquals(1, sent.clipData!!.itemCount)
        assertNull(sent.clipData!!.getItemAt(0).uri)
        assertEquals(2, streams(sent).size)
    }

    @Test
    fun aRefusedRunSendsNothing() {
        val activity = start(Intent().putExtra("count", 201))
        assertNull(shadowOf(activity).nextStartedActivity)
        assertTrue(activity.isFinishing)
    }

    @Test
    fun theLargestShareStaysFarUnderTheBinderBuffer() {
        val sent = Sharer.shareIntent(ShareRequest(200, 20, 20, 1_024, 0, true))
        val parcel = Parcel.obtain()
        try {
            sent.writeToParcel(parcel, 0)
            assertTrue("${parcel.dataSize()} bytes", parcel.dataSize() < 400_000)
        } finally {
            parcel.recycle()
        }
    }

    @Test
    fun theProviderServesEachLinkWithItsNameSizeAndStall() {
        val provider = Robolectric.setupContentProvider(FilesProvider::class.java, Sharer.AUTHORITY)
        val request = ShareRequest(count = 2, long = 1, nulls = 0, bytes = 5_000, stallMs = 200, grant = true)
        val long = Sharer.link(request, 1)
        val short = Sharer.link(request, 2)
        assertTrue(long.toString().length > 1_024)
        assertTrue(short.toString().length < 1_024)

        provider.query(short, null, null, null, null)!!.use {
            assertTrue(it.moveToFirst())
            assertEquals("qa-share-2.txt", it.getString(it.getColumnIndexOrThrow(OpenableColumns.DISPLAY_NAME)))
            assertEquals(5_000L, it.getLong(it.getColumnIndexOrThrow(OpenableColumns.SIZE)))
        }
        assertEquals("text/plain", provider.getType(short))
        val started = System.nanoTime()
        val bytes = ParcelFileDescriptor.AutoCloseInputStream(provider.openFile(short, "r")).use { it.readBytes() }
        assertTrue((System.nanoTime() - started) / 1_000_000 >= 200)
        assertEquals(5_000, bytes.size)
        // The long link is served at its size too.
        assertEquals(5_000L, provider.openFile(long, "r").use { it.statSize })

        val other = Uri.parse("content://${Sharer.AUTHORITY}/other")
        val elsewhere = Uri.parse(short.toString().replace(Sharer.AUTHORITY, "app.mailcrane.debug.files"))
        assertNull(provider.query(other, null, null, null, null))
        assertNull(provider.getType(other))
        for (bad in listOf(other, elsewhere, Uri.parse(short.toString().replace("stall=200", "stall=180001")))) {
            assertTrue("$bad", runCatching { provider.openFile(bad, "r") }.exceptionOrNull() is FileNotFoundException)
        }
        assertTrue(runCatching { provider.openFile(short, "w") }.exceptionOrNull() is FileNotFoundException)
    }

    private fun contents(
        name: String,
        bytes: Int,
    ): ByteArray =
        java.io
            .ByteArrayOutputStream()
            .also { Sharer.writeContents(name, bytes, it) }
            .toByteArray()

    @Test
    fun eachLinkOfAShareHasContentsOfItsOwnAtItsExactSize() {
        // #3098: the app drops a second file with the same contents as already attached (#1442), so n links must be n
        // different files, at every size from 16 bytes.
        for (n in listOf(3, 60)) {
            for (bytes in listOf(16, 1_024, 100_000)) {
                val all = (1..n).map { contents("qa-share-$it.txt", bytes) }
                assertTrue("$n at $bytes", all.all { it.size == bytes })
                assertEquals("$n at $bytes", n, all.map { it.toList() }.toSet().size)
            }
        }
    }

    @Test
    fun theSameLinkGivesTheSameContentsAndZeroBytesStayEmpty() {
        for (bytes in listOf(1, 15, 16, 1_024, 100_000)) {
            assertTrue("$bytes", contents("qa-share-7.txt", bytes).contentEquals(contents("qa-share-7.txt", bytes)))
        }
        assertEquals(0, contents("qa-share-1.txt", 0).size)
        // The name is in the first line, for whoever opens the file.
        assertTrue(String(contents("qa-share-7.txt", 1_024)).lineSequence().first().endsWith(" qa-share-7.txt"))
    }

    @Test
    fun aNameOverAThousandCharactersIsHashedNotWrittenOut() {
        val one = "a".repeat(1_100) + "1.txt"
        val two = "a".repeat(1_100) + "2.txt"
        val first = contents(one, 2_048)
        assertEquals(2_048, first.size)
        assertFalse(String(first).contains("a".repeat(100)))
        assertFalse(first.contentEquals(contents(two, 2_048)))
    }

    @Test
    fun theProviderServesDifferentFilesForOneShareAndKeepsItsCacheBounded() {
        val provider = Robolectric.setupContentProvider(FilesProvider::class.java, Sharer.AUTHORITY)
        val request = ShareRequest(count = 3, long = 1, nulls = 0, bytes = 64, stallMs = 0, grant = true)
        val read = { uri: Uri ->
            ParcelFileDescriptor.AutoCloseInputStream(provider.openFile(uri, "r")).use { it.readBytes().toList() }
        }
        val served = (1..3).map { read(Sharer.link(request, it)) }
        assertEquals(3, served.toSet().size)
        assertTrue(served.all { it.size == 64 })
        assertEquals(served[1], read(Sharer.link(request, 2)))

        val dir = java.io.File(context.cacheDir, "qa-share")
        for (i in 1..Sharer.MAX_LINKS + 40) {
            read(
                Sharer.link(
                    request.copy(count = Sharer.MAX_LINKS, long = 0, bytes = 8 + i % 3),
                    1 + i % Sharer.MAX_LINKS,
                ),
            )
        }
        val left = dir.listFiles().orEmpty()
        assertTrue("${left.size} files", left.size <= Sharer.MAX_LINKS)
        assertTrue(left.none { it.name.endsWith(".tmp") })
    }

    @Test
    fun aTempFileLeftByADeadProcessIsClearedWhenTheProviderStarts() {
        val dir = java.io.File(context.cacheDir, "qa-share").apply { mkdirs() }
        val left = java.io.File(dir, "qa-share123.tmp").apply { writeText("half written") }
        val kept = java.io.File(dir, "${Sharer.nameHash("qa-share-1.txt")}-12.txt").apply { writeText("qa-share 012") }
        Robolectric.setupContentProvider(FilesProvider::class.java, Sharer.AUTHORITY)
        assertFalse(left.exists())
        assertTrue(kept.exists())
    }
}
