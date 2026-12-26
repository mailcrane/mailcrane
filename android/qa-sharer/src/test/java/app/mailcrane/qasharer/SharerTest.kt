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
        // The same size again comes from the cached file.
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
}
