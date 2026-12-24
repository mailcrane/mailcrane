package app.mailcrane.ui.message

import android.app.Application
import android.content.ActivityNotFoundException
import android.content.ContextWrapper
import android.content.Intent
import android.net.Uri
import android.webkit.WebView
import androidx.activity.ComponentActivity
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.core.InlinePart
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowLooper
import java.util.concurrent.TimeUnit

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
        val image = Uri.parse("https://example.com/a.png")
        val blocked = print(allowRemote = false).webViewClient as SafeWebViewClient
        assertNotNull(blocked.intercept(image))
        val allowed = print(allowRemote = true)
        assertFalse(allowed.settings.blockNetworkLoads)
        assertNull((allowed.webViewClient as SafeWebViewClient).intercept(image))
        // Never plain http, whatever the choice.
        assertNotNull((allowed.webViewClient as SafeWebViewClient).intercept(Uri.parse("http://example.com/a.png")))
    }

    @Test
    fun inlineImagesComeFromTheMessage() {
        val part = InlinePart("image/png", byteArrayOf(1, 2, 3))
        val view =
            printMessage(context, "<p>Hello</p>", "Lunch", false, inlinePart = {
                if (it ==
                    "logo"
                ) {
                    part
                } else {
                    null
                }
            }) { _, _ -> }
        val client = view.webViewClient as SafeWebViewClient
        val served = client.intercept(Uri.parse("$CID_SCHEME://part/logo"))!!
        assertEquals(200, served.statusCode)
        assertEquals("image/png", served.mimeType)
    }

    /** #1407 QA: a job that can't start says so, so Print takes a tap again. */
    @Test
    fun aJobThatCannotStartIsDropped() {
        var notStarted = 0
        val view =
            printMessage(
                context,
                "<p>Hello</p>",
                "Lunch",
                false,
                inlinePart = { null },
                onNotStarted = { notStarted++ },
            ) { _, _ ->
                throw IllegalStateException("no activity")
            }
        // Doesn't crash the app.
        view.webViewClient.onPageFinished(view, null)
        assertNull(started.firstOrNull())
        assertEquals(1, notStarted)
    }

    /** #1407 review: a rotation while the page loads drops the print, so the old activity isn't kept for good. */
    @Test
    fun aPrintStillLoadingGoesWithItsActivity() {
        val activity = Robolectric.buildActivity(ComponentActivity::class.java).setup()
        var notStarted = 0
        val view =
            printMessage(
                activity.get(),
                "<p>Hello</p>",
                "Lunch",
                false,
                inlinePart = { null },
                onNotStarted = { notStarted++ },
            ) { loaded, name ->
                started += loaded to name
            }
        activity.destroy()
        view.webViewClient.onPageFinished(view, null)
        assertTrue(started.isEmpty())
        assertEquals(1, notStarted)
    }

    /** #1407 QA: a share sheet nothing can open says so, so Share takes a tap again. */
    @Test
    fun shareSaysWhetherTheSheetWasAskedFor() {
        val activity = Robolectric.buildActivity(ComponentActivity::class.java).setup()
        assertTrue(shareMessage(activity.get(), "Lunch", "Noon?", "Share message"))
        for (refusal in listOf(ActivityNotFoundException(), RuntimeException("too large"))) {
            val refusing =
                object : ContextWrapper(context) {
                    override fun startActivity(intent: Intent) = throw refusal
                }
            assertFalse(shareMessage(refusing, "Lunch", "Noon?", "Share message"))
        }
    }

    /** #1407 review: a page that loads once the reader was left opens no print dialog, and says so. */
    @Test
    fun aPrintNoLongerWantedOpensNoDialog() {
        var notStarted = 0
        val view =
            printMessage(
                context,
                "<p>Hello</p>",
                "Lunch",
                false,
                inlinePart = { null },
                onNotStarted = { notStarted++ },
                stillWanted = { false },
            ) { loaded, name ->
                started += loaded to name
            }
        view.webViewClient.onPageFinished(view, null)
        assertTrue(started.isEmpty())
        assertEquals(1, notStarted)
    }

    /** #1833 item 3: the job running, a dying renderer neither destroys the view nor frees the guard. */
    @Test
    fun aRendererThatDiesAfterTheJobStartedLeavesItAlone() {
        var notStarted = 0
        var onStarted = 0
        val view =
            printMessage(
                context,
                "<p>Hello</p>",
                "Lunch",
                false,
                inlinePart = { null },
                onNotStarted = { notStarted++ },
                onStarted = { onStarted++ },
            ) { loaded, name ->
                started += loaded to name
            }
        view.webViewClient.onPageFinished(view, null)
        assertEquals(1, onStarted)
        assertTrue(view.webViewClient.onRenderProcessGone(view, null))
        assertEquals(0, notStarted)
        assertEquals(1, started.size)
    }

    /** #1833 item 3: before the job started, a dying renderer still drops the print and says so. */
    @Test
    fun aJobThatCannotStartDoesNotSayItStarted() {
        var onStarted = 0
        val view =
            printMessage(
                context,
                "<p>Hello</p>",
                "Lunch",
                false,
                inlinePart = { null },
                onStarted = { onStarted++ },
            ) { _, _ ->
                throw IllegalStateException("no activity")
            }
        view.webViewClient.onPageFinished(view, null)
        assertEquals(0, onStarted)
    }

    /** #1407 review: a renderer that dies drops the print, without taking the app down. */
    @Test
    fun aPrintWhoseRendererDiesIsDropped() {
        var notStarted = 0
        val view =
            printMessage(
                context,
                "<p>Hello</p>",
                "Lunch",
                false,
                inlinePart = { null },
                onNotStarted = { notStarted++ },
            ) { loaded, name ->
                started += loaded to name
            }
        assertTrue(view.webViewClient.onRenderProcessGone(view, null))
        view.webViewClient.onPageFinished(view, null)
        assertTrue(started.isEmpty())
        assertEquals(1, notStarted)
    }

    /** #1833 review: a page that never finishes is dropped after the deadline, so Print and Share take a tap again. */
    @Test
    fun aPageThatNeverFinishesIsDroppedAtTheDeadline() {
        var notStarted = 0
        val view =
            printMessage(
                context,
                "<p>Hello</p>",
                "Lunch",
                false,
                inlinePart = { null },
                onNotStarted = { notStarted++ },
            ) { loaded, name ->
                started += loaded to name
            }
        ShadowLooper.idleMainLooper(PRINT_LOAD_DEADLINE_MS - 1, TimeUnit.MILLISECONDS)
        assertEquals("not yet", 0, notStarted)
        ShadowLooper.idleMainLooper(1, TimeUnit.MILLISECONDS)
        assertEquals(1, notStarted)
        // The late finish starts nothing.
        view.webViewClient.onPageFinished(view, null)
        assertTrue(started.isEmpty())
        assertEquals(1, notStarted)
    }

    /** A page that finished in time is not dropped by the deadline. */
    @Test
    fun aPageThatFinishedInTimeIsLeftAloneByTheDeadline() {
        var notStarted = 0
        val view =
            printMessage(
                context,
                "<p>Hello</p>",
                "Lunch",
                false,
                inlinePart = { null },
                onNotStarted = { notStarted++ },
            ) { loaded, name ->
                started += loaded to name
            }
        view.webViewClient.onPageFinished(view, null)
        ShadowLooper.idleMainLooper(PRINT_LOAD_DEADLINE_MS * 2, TimeUnit.MILLISECONDS)
        assertEquals(1, started.size)
        assertEquals(0, notStarted)
    }
}
