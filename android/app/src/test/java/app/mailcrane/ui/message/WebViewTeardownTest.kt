package app.mailcrane.ui.message

import android.app.Application
import android.content.Context
import android.view.ViewParent
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebView
import android.widget.FrameLayout
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.time.Duration

/** #2253: a released message web view leaves the hierarchy first and is destroyed later, once. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class WebViewTeardownTest {
    private val context: Context = ApplicationProvider.getApplicationContext()

    /** Counts its destroys, and where it was when destroyed. */
    private class CountingWebView(
        context: Context,
    ) : WebView(context) {
        var destroys = 0
        var parentAtDestroy: ViewParent? = null

        override fun destroy() {
            destroys++
            parentAtDestroy = parent
            super.destroy()
        }
    }

    private val pending = mutableListOf<Runnable>()

    private fun runPending() {
        val now = pending.toList()
        pending.clear()
        now.forEach { it.run() }
    }

    private fun attached(): Pair<FrameLayout, CountingWebView> {
        val parent = FrameLayout(context)
        val view = CountingWebView(context)
        parent.addView(view)
        return parent to view
    }

    @Test
    fun itLeavesTheHierarchyAtOnceAndIsDestroyedOnlyLater() {
        val (parent, view) = attached()

        releaseWebView(view) { pending += it }

        assertNull(view.parent)
        assertEquals(0, parent.childCount)
        assertEquals(0, view.destroys)
        assertEquals(1, pending.size)

        runPending()

        assertEquals(1, view.destroys)
        // Destroyed after it was taken out, never while still in a display list's parent.
        assertNull(view.parentAtDestroy)
    }

    @Test
    fun aSecondReleaseDestroysNothingMore() {
        val (_, view) = attached()

        releaseWebView(view) { pending += it }
        releaseWebView(view) { pending += it }
        assertEquals(1, pending.size)
        runPending()
        releaseWebView(view) { pending += it }
        runPending()

        assertEquals(1, view.destroys)
    }

    @Test
    fun theDefaultDestroysAfterTheNextFrame() {
        val (_, view) = attached()

        releaseWebView(view)

        assertEquals(0, view.destroys)
        // A frame or more later (Robolectric posts frame callbacks a little ahead).
        shadowOf(context.mainLooper).idleFor(Duration.ofMillis(100))
        assertEquals(1, view.destroys)
    }

    @Test
    fun aDeadRendererBetweenReleaseAndDestroyIsHandledAndToldToNoOne() {
        val (_, view) = attached()
        val told = mutableListOf<Boolean>()
        val client = SafeWebViewClient(inlinePart = { null }, onOpenLink = {}, onRenderGone = { _, c -> told += c })

        releaseWebView(view) { pending += it }
        // True: handled, so the app isn't killed with the renderer, even for a view on its way out.
        assertTrue(client.onRenderProcessGone(view, crash()))
        runPending()

        assertTrue(told.isEmpty())
        assertEquals(1, view.destroys)
    }

    @Test
    fun aViewWhoseRendererDiedIsStillRemovedAndDestroyedOnce() {
        val (_, view) = attached()
        val told = mutableListOf<Boolean>()
        val client = SafeWebViewClient(inlinePart = { null }, onOpenLink = {}, onRenderGone = { _, c -> told += c })

        assertTrue(client.onRenderProcessGone(view, crash()))
        assertEquals(listOf(true), told)
        assertFalse(isReleased(view))

        releaseWebView(view) { pending += it }
        assertNull(view.parent)
        runPending()
        assertEquals(1, view.destroys)
    }

    private fun crash() =
        object : RenderProcessGoneDetail() {
            override fun didCrash() = true

            override fun rendererPriorityAtExit() = 0
        }
}
