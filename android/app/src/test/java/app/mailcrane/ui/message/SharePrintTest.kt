package app.mailcrane.ui.message

import android.app.Application
import android.content.Intent
import android.webkit.WebView
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #1407: the share sheet's intent, the print job's name, and the print web view's lock-down. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class SharePrintTest {
    private val context: Application = ApplicationProvider.getApplicationContext()

    // ---------------------------------------------------------------- share

    private fun sent(chooser: Intent): Intent {
        assertEquals(Intent.ACTION_CHOOSER, chooser.action)
        @Suppress("DEPRECATION")
        return chooser.getParcelableExtra(Intent.EXTRA_INTENT)!!
    }

    @Test
    fun shareSendsPlainTextWithTheSubjectInAChooser() {
        val chooser = shareIntent("Lunch", "See you at noon.", "Share message")
        assertEquals("Share message", chooser.getCharSequenceExtra(Intent.EXTRA_TITLE).toString())
        val send = sent(chooser)
        assertEquals(Intent.ACTION_SEND, send.action)
        assertEquals("text/plain", send.type)
        assertEquals("See you at noon.", send.getStringExtra(Intent.EXTRA_TEXT))
        assertEquals("Lunch", send.getStringExtra(Intent.EXTRA_SUBJECT))
        // Only text: no stream, so no file or content URI leaves the app.
        assertFalse(send.hasExtra(Intent.EXTRA_STREAM))
    }

    @Test
    fun aMessageWithoutASubjectSharesNoSubject() {
        val send = sent(shareIntent("", "Body", "Share message"))
        assertFalse(send.hasExtra(Intent.EXTRA_SUBJECT))
        assertEquals("Body", send.getStringExtra(Intent.EXTRA_TEXT))
    }

    // ---------------------------------------------------------------- the job name

    @Test
    fun theJobIsNamedAfterTheSubject() {
        assertEquals("Lunch", printJobName("  Lunch \n", "Message"))
        assertEquals("Message", printJobName(" \t", "Message"))
    }

    @Test
    fun aLongSubjectIsCutWithoutSplittingAnEmoji() {
        assertEquals("a".repeat(PRINT_JOB_NAME_MAX), printJobName("a".repeat(PRINT_JOB_NAME_MAX), "Message"))
        // 59 letters then a two-unit emoji: 60 code points, kept whole.
        val edge = "a".repeat(PRINT_JOB_NAME_MAX - 1) + "📧"
        assertEquals(edge, printJobName(edge + "more", "Message"))
        val emojis = "📧".repeat(PRINT_JOB_NAME_MAX + 5)
        val cut = printJobName(emojis, "Message")
        assertEquals(PRINT_JOB_NAME_MAX, cut.codePointCount(0, cut.length))
    }

    // ---------------------------------------------------------------- print

    private val started = mutableListOf<Pair<WebView, String>>()

    private fun print(allowRemote: Boolean): WebView =
        printMessage(context, "<p>Hello</p>", "Lunch", allowRemote, inlinePart = { null }) { view, name ->
            started += view to name
        }

    @Test
    fun theJobStartsOnceThePageHasLoaded() {
        val view = print(allowRemote = false)
        assertTrue(started.isEmpty())
        val client = view.webViewClient
        client.onPageFinished(view, null)
        // A second load (a redirect, a reload) doesn't print twice.
        client.onPageFinished(view, null)
        assertEquals(listOf(view to "Lunch"), started)
    }

    @Test
    fun thePrintViewIsLockedDownLikeTheReader() {
        val view = print(allowRemote = false)
        assertFalse(view.settings.javaScriptEnabled)
        assertFalse(view.settings.allowFileAccess)
        assertFalse(view.settings.allowContentAccess)
        assertFalse(view.settings.safeBrowsingEnabled)
        assertTrue(view.settings.blockNetworkLoads)
        assertTrue(view.webViewClient is SafeWebViewClient)
    }

    @Test
    fun remoteContentLoadsOnlyWhenTheReaderAllowedIt() {
        assertFalse(print(allowRemote = true).settings.blockNetworkLoads)
    }

    @Test
    fun aJobThatCannotStartIsDropped() {
        val view =
            printMessage(context, "<p>Hello</p>", "Lunch", false, inlinePart = { null }) { _, _ ->
                throw IllegalStateException("no activity")
            }
        // Doesn't crash the app.
        view.webViewClient.onPageFinished(view, null)
        assertNull(started.firstOrNull())
    }
}
