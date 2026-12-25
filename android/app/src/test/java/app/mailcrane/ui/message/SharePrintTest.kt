package app.mailcrane.ui.message

import android.app.Application
import android.content.ActivityNotFoundException
import android.content.ContextWrapper
import android.content.Intent
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.print.CountingAdapter
import android.print.PrintAttributes
import android.print.RecordingLayoutCallback
import android.print.RecordingWriteCallback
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
            null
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
            }) { _, _ -> null }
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
                null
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
                null
            }
        view.webViewClient.onPageFinished(view, null)
        assertTrue(started.isEmpty())
        assertEquals(1, notStarted)
    }

    /**
     * #1833 item 3, #2904: the job running, a dying renderer neither destroys the view nor frees the guard; it tells the job once
     * the job, once, which is what releases the view (the adapter's onFinish).
     */
    @Test
    fun aRendererThatDiesAfterTheJobStartedTellsTheJobOnce() {
        var notStarted = 0
        var onStarted = 0
        var told = 0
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
                val tell: () -> Unit = { told++ }
                tell
            }
        view.webViewClient.onPageFinished(view, null)
        assertEquals(1, onStarted)
        assertEquals(0, told)
        assertTrue(view.webViewClient.onRenderProcessGone(view, null))
        assertEquals(1, told)
        // A second report tells it nothing more.
        assertTrue(view.webViewClient.onRenderProcessGone(view, null))
        assertEquals(1, told)
        assertEquals(0, notStarted)
        assertEquals(1, started.size)
    }

    /** #2904: a job whose notice throws doesn't take the app down with the renderer. */
    @Test
    fun aNoticeThatThrowsDoesNotCrashTheApp() {
        val view =
            printMessage(context, "<p>Hello</p>", "Lunch", false, inlinePart = { null }) { loaded, name ->
                started += loaded to name
                val tell: () -> Unit = { throw IllegalStateException("notice failed") }
                tell
            }
        view.webViewClient.onPageFinished(view, null)
        assertTrue(view.webViewClient.onRenderProcessGone(view, null))
    }

    /** #2904: a renderer that dies before the job started has no job to tell. */
    @Test
    fun aRendererThatDiesBeforeTheJobStartedTellsNothing() {
        var told = 0
        val view =
            printMessage(context, "<p>Hello</p>", "Lunch", false, inlinePart = { null }) { _, _ ->
                val tell: () -> Unit = { told++ }
                tell
            }
        assertTrue(view.webViewClient.onRenderProcessGone(view, null))
        view.webViewClient.onPageFinished(view, null)
        assertEquals(0, told)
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
                null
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
                null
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

    /** Print, in an activity (a lifecycle owner) at the given controller, counting the callbacks. */
    private class Prints {
        var notStarted = 0
        var timedOut = 0
        var started = 0
    }

    private fun printIn(
        activity: ComponentActivity,
        counts: Prints,
    ) = printMessage(
        activity,
        "<p>Hello</p>",
        "Lunch",
        false,
        inlinePart = { null },
        onNotStarted = { counts.notStarted++ },
        onTimedOut = { counts.timedOut++ },
        onStarted = { counts.started++ },
    ) { _, _ -> null }

    /** #2908 item 1: the deadline says so (once), after freeing the guard; a drop for another reason does not. */
    @Test
    fun aPrintDroppedAtTheDeadlineSaysSoOnce() {
        val controller = Robolectric.buildActivity(ComponentActivity::class.java).setup()
        val counts = Prints()
        printIn(controller.get(), counts)
        ShadowLooper.idleMainLooper(PRINT_LOAD_DEADLINE_MS, TimeUnit.MILLISECONDS)
        assertEquals(1, counts.notStarted)
        assertEquals(1, counts.timedOut)
        // The activity going afterwards is no second drop.
        controller.pause().stop().destroy()
        assertEquals(1, counts.notStarted)
        assertEquals(1, counts.timedOut)
    }

    /** #2908: a renderer that dies, or an activity that is destroyed, drops the print without the timeout notice. */
    @Test
    fun aDropForAnotherReasonIsNotATimeout() {
        val controller = Robolectric.buildActivity(ComponentActivity::class.java).setup()
        val counts = Prints()
        printIn(controller.get(), counts)
        controller.pause().stop().destroy()
        ShadowLooper.idleMainLooper(PRINT_LOAD_DEADLINE_MS * 2, TimeUnit.MILLISECONDS)
        assertEquals(1, counts.notStarted)
        assertEquals(0, counts.timedOut)
    }

    /** #2908 item 3: once the deadline has fired the activity's lifecycle holds no observer of the print. */
    @Test
    fun theLifecycleObserverIsRemovedWhenTheDeadlineFires() {
        val controller = Robolectric.buildActivity(ComponentActivity::class.java).setup()
        val lifecycle = controller.get().lifecycle as androidx.lifecycle.LifecycleRegistry
        val before = lifecycle.observerCount
        printIn(controller.get(), Prints())
        assertEquals(before + 1, lifecycle.observerCount)
        ShadowLooper.idleMainLooper(PRINT_LOAD_DEADLINE_MS, TimeUnit.MILLISECONDS)
        assertEquals(before, lifecycle.observerCount)
    }

    /** #2908 item 2: the time the activity is stopped does not count; on return the page gets the full time again. */
    @Test
    fun theDeadlineWaitsWhileTheActivityIsStopped() {
        val controller = Robolectric.buildActivity(ComponentActivity::class.java).setup()
        val counts = Prints()
        printIn(controller.get(), counts)
        ShadowLooper.idleMainLooper(PRINT_LOAD_DEADLINE_MS - 1_000, TimeUnit.MILLISECONDS)
        controller.pause().stop()
        ShadowLooper.idleMainLooper(PRINT_LOAD_DEADLINE_MS * 3, TimeUnit.MILLISECONDS)
        assertEquals("not dropped while stopped", 0, counts.notStarted)
        controller.start().resume()
        ShadowLooper.idleMainLooper(PRINT_LOAD_DEADLINE_MS - 1, TimeUnit.MILLISECONDS)
        assertEquals("the full time again", 0, counts.notStarted)
        ShadowLooper.idleMainLooper(1, TimeUnit.MILLISECONDS)
        assertEquals("a page that never progresses is still dropped", 1, counts.notStarted)
        assertEquals(1, counts.timedOut)
    }

    /** #2943 review: a page that finishes in the background must not open a print dialog over another app. */
    @Test
    fun aPageThatFinishesWhileTheActivityIsStoppedOpensNoDialog() {
        val controller = Robolectric.buildActivity(ComponentActivity::class.java).setup()
        val counts = Prints()
        val view = printIn(controller.get(), counts)
        controller.pause().stop()
        view.webViewClient.onPageFinished(view, null)
        assertEquals("no dialog", 0, counts.started)
        assertEquals(1, counts.notStarted)
        assertEquals(0, counts.timedOut)
    }

    /** The deadline and the page's end in the same frame: one wins, and the other does nothing. */
    @Test
    fun aPageThatFinishesJustBeforeTheDeadlineIsNotTimedOut() {
        val controller = Robolectric.buildActivity(ComponentActivity::class.java).setup()
        val counts = Prints()
        val view = printIn(controller.get(), counts)
        ShadowLooper.idleMainLooper(PRINT_LOAD_DEADLINE_MS - 1, TimeUnit.MILLISECONDS)
        view.webViewClient.onPageFinished(view, null)
        ShadowLooper.idleMainLooper(PRINT_LOAD_DEADLINE_MS, TimeUnit.MILLISECONDS)
        assertEquals(1, counts.started)
        assertEquals(0, counts.notStarted)
        assertEquals(0, counts.timedOut)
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
                null
            }
        view.webViewClient.onPageFinished(view, null)
        ShadowLooper.idleMainLooper(PRINT_LOAD_DEADLINE_MS * 2, TimeUnit.MILLISECONDS)
        assertEquals(1, started.size)
        assertEquals(0, notStarted)
    }

    private fun target(): ParcelFileDescriptor {
        val file = java.io.File.createTempFile("print", ".pdf")
        file.deleteOnExit()
        return ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_WRITE)
    }

    private fun releasing(
        adapter: CountingAdapter,
        done: () -> Unit = {},
    ) = ReleasingAdapter(adapter, done)

    /** #2904: a live adapter passes layout and write through to the web view's own adapter. */
    @Test
    fun anAdapterWhoseRendererLivesPassesLayoutAndWriteOn() {
        val inner = CountingAdapter()
        val adapter = releasing(inner)
        val layout = RecordingLayoutCallback()
        val write = RecordingWriteCallback()
        adapter.onLayout(null, PrintAttributes.Builder().build(), null, layout, null)
        adapter.onWrite(emptyArray(), target(), null, write)
        assertEquals(1, inner.layouts)
        assertEquals(1, inner.writes)
        assertEquals(1, layout.finished)
        assertEquals(1, write.finished)
    }

    /** #2904: once the renderer is gone the web view's adapter is not called again; layout and write fail cleanly. */
    @Test
    fun anAdapterWhoseRendererIsGoneFailsLayoutAndWriteWithoutTouchingTheView() {
        val inner = CountingAdapter()
        var done = 0
        val adapter = releasing(inner) { done++ }
        adapter.rendererGone = true
        val layout = RecordingLayoutCallback()
        val write = RecordingWriteCallback()
        adapter.onLayout(null, PrintAttributes.Builder().build(), null, layout, null)
        adapter.onWrite(emptyArray(), target(), null, write)
        assertEquals(0, inner.layouts)
        assertEquals(0, inner.writes)
        assertEquals(1, layout.failed)
        assertEquals(1, write.failed)
        // The job still ends the usual way: the view is released once.
        adapter.onFinish()
        assertEquals("a dead renderer's adapter isn't told", 0, inner.finishes)
        assertEquals(1, done)
    }

    /** #2904: the notice never undoes a document already written: what finished stays finished, only later asks fail. */
    @Test
    fun aRendererThatDiesAfterTheDocumentWasWrittenKeepsItWritten() {
        val inner = CountingAdapter()
        val adapter = releasing(inner)
        val write = RecordingWriteCallback()
        adapter.onWrite(emptyArray(), target(), null, write)
        adapter.rendererGone = true
        assertEquals(1, write.finished)
        assertEquals(0, write.failed)
        assertEquals(1, inner.writes)
    }
}
