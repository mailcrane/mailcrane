package app.mailcrane.ui.message

import android.app.Application
import android.content.ClipData
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.net.Uri
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #3127: a web link over 8,192 characters is never handed to another app, and whatever the platform throws when it
 * refuses an intent or a clip is caught. The expected values are this test's own literals.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class LinkLimitsTest {
    private val app = ApplicationProvider.getApplicationContext<Application>()

    /** A context that counts the activities it was asked to start, and refuses them with [refusal] when set. */
    private class Starts(
        base: Context,
        val refusal: RuntimeException? = null,
    ) : ContextWrapper(base) {
        var asked = 0

        override fun startActivity(intent: Intent?) {
            asked++
            refusal?.let { throw it }
        }
    }

    @Test
    fun theCapIsCountedInCharacters() {
        assertFalse(tooLongToOpen("a".repeat(8_192)))
        assertTrue(tooLongToOpen("a".repeat(8_193)))
        // Three UTF-8 bytes each, a link at the cap still stays under 32 KB.
        assertTrue("€".repeat(8_192).toByteArray(Charsets.UTF_8).size < 32 * 1024)
    }

    @Test
    fun aLongLinkIsShownCut() {
        val shown = shownLink("https://example.org/" + "a".repeat(600_000))
        assertEquals(2_001, shown.length)
        assertTrue(shown.endsWith("…"))
        assertEquals("https://example.org/a", shownLink("https://example.org/a"))
        assertEquals("a".repeat(2_000), shownLink("a".repeat(2_000)))
    }

    @Test
    fun aCutNeverSplitsASurrogatePair() {
        // 1,999 characters, then an emoji (two chars) across the cut.
        val shown = shownLink("a".repeat(1_999) + "\uD83D\uDE00" + "b".repeat(10))
        assertEquals("a".repeat(1_999) + "…", shown)
    }

    @Test
    fun aLinkOverTheCapIsNeverHandedToTheBrowser() {
        val context = Starts(app)
        assertFalse(openLink(context, Uri.parse("https://example.org/" + "a".repeat(600_000))))
        assertEquals(0, context.asked)
        val atCap = "https://example.org/".let { it + "a".repeat(8_192 - it.length) }
        assertTrue(openLink(context, Uri.parse(atCap)))
        assertEquals(1, context.asked)
    }

    @Test
    fun aRefusedIntentIsCaught() {
        // What the platform throws when the binder refuses the transaction, and when no app takes the link.
        for (refusal in listOf(RuntimeException("binder"), android.content.ActivityNotFoundException())) {
            val context = Starts(app, refusal)
            assertFalse(openLink(context, Uri.parse("https://example.org/a")))
            assertEquals(1, context.asked)
        }
    }

    @Test
    fun anyOtherSchemeStillDoesNothing() {
        val context = Starts(app)
        assertTrue(openLink(context, Uri.parse("javascript:alert(1)")))
        assertEquals(0, context.asked)
    }

    @Test
    fun aRefusedCopyIsCaught() {
        assertFalse(copyLinkWith(app, "https://example.org/a") { throw RuntimeException("binder") })
        var clip: ClipData? = null
        assertTrue(copyLinkWith(app, "https://example.org/a") { clip = it })
        assertEquals("https://example.org/a", clip?.getItemAt(0)?.text)
    }

    @Test
    fun aRefusedAttachmentIntentIsCaught() {
        val dir = java.io.File(app.cacheDir, "attachments").apply { mkdirs() }
        val file = java.io.File(dir, "x.txt").apply { writeText("x") }
        val context = Starts(app, RuntimeException("binder"))
        assertFalse(openAttachment(context, file, "text/plain"))
        assertEquals(1, context.asked)
    }
}
