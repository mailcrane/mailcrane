package app.mailcrane.ui.message

import android.app.Application
import android.view.View
import android.view.ViewGroup
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebView
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowSystemClock
import java.time.Duration

/** #1802: a message web view whose renderer dies is dropped, the app keeps running, and Retry shows it again. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class SafeWebViewRenderGoneTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val body = "<html><body><p>Hello</p></body></html>"
    private val quote = "<html><body><p>Earlier</p></body></html>"

    private fun webViews(): List<WebView> {
        val found = mutableListOf<WebView>()

        fun walk(view: View) {
            if (view is WebView) found += view
            if (view is ViewGroup) for (i in 0 until view.childCount) walk(view.getChildAt(i))
        }
        walk(compose.activity.window.decorView)
        return found
    }

    private fun WebView.loaded(): String? = shadowOf(this).lastLoadDataWithBaseURL?.data

    /** A renderer's end: a crash, or the system stopping it to free memory. */
    private fun detail(crashed: Boolean) =
        object : RenderProcessGoneDetail() {
            override fun didCrash() = crashed

            override fun rendererPriorityAtExit() = 0
        }

    /** Kills [view]'s renderer, as the system does, on the main thread. Returns what the client answered. */
    private fun kill(
        view: WebView,
        crashed: Boolean = true,
    ): Boolean {
        var handled = false
        compose.runOnUiThread { handled = view.webViewClient.onRenderProcessGone(view, detail(crashed)) }
        compose.waitForIdle()
        return handled
    }

    @Test
    fun theClientHandlesItAndHandsOverTheDeadView() {
        val gone = mutableListOf<Pair<WebView, Boolean>>()
        val client =
            SafeWebViewClient(
                inlinePart = { null },
                onOpenLink = {},
                onRenderGone = { view, crashed -> gone += view to crashed },
            )
        val view = WebView(compose.activity)
        // True: handled, so the app isn't killed with the renderer.
        assertTrue(client.onRenderProcessGone(view, detail(crashed = true)))
        assertTrue(client.onRenderProcessGone(view, detail(crashed = false)))
        // No detail is taken for a crash.
        assertTrue(client.onRenderProcessGone(view, null))
        assertEquals(listOf(view to true, view to false, view to true), gone)
    }

    @Test
    fun aDeadViewIsReplacedByANoticeAndRetryShowsTheMessageAgain() {
        compose.setContent {
            SafeWebView(body, allowRemote = false, inlinePart = { null }, onOpenLink = {}, Modifier.testTag("body"))
        }
        compose.waitForIdle()
        val first = webViews().single()
        assertEquals(body, first.loaded())

        assertTrue(kill(first))

        // The dead view left the screen and was destroyed, never used again.
        assertTrue(shadowOf(first).wasDestroyCalled())
        assertTrue(webViews().isEmpty())
        compose.onNodeWithTag("message-html-gone", useUnmergedTree = true).assertIsDisplayed()

        compose.onNodeWithTag("message-html-retry", useUnmergedTree = true).performClick()
        compose.waitForIdle()

        val second = webViews().single()
        assertNotSame(first, second)
        assertEquals(body, second.loaded())
        compose.onNodeWithTag("message-html-gone", useUnmergedTree = true).assertDoesNotExist()
    }

    @Test
    fun aRendererStoppedForMemoryIsReplacedWithoutANotice() {
        compose.setContent {
            SafeWebView(body, allowRemote = false, inlinePart = { null }, onOpenLink = {})
        }
        compose.waitForIdle()
        val first = webViews().single()

        assertTrue(kill(first, crashed = false))

        assertTrue(shadowOf(first).wasDestroyCalled())
        compose.onNodeWithTag("message-html-gone", useUnmergedTree = true).assertDoesNotExist()
        val second = webViews().single()
        assertNotSame(first, second)
        assertEquals(body, second.loaded())
    }

    @Test
    fun aRendererStoppedForMemoryAgainShowsTheNoticeRatherThanLoop() {
        // A message that keeps running the renderer out of memory: one silent reload, then the notice (#1855 review).
        compose.setContent {
            SafeWebView(body, allowRemote = false, inlinePart = { null }, onOpenLink = {})
        }
        compose.waitForIdle()
        val first = webViews().single()
        assertTrue(kill(first, crashed = false))
        val second = webViews().single()
        assertNotSame(first, second)

        assertTrue(kill(second, crashed = false))

        assertTrue(shadowOf(second).wasDestroyCalled())
        assertTrue(webViews().isEmpty())
        compose.onNodeWithTag("message-html-gone", useUnmergedTree = true).assertIsDisplayed()
        compose.onNodeWithTag("message-html-retry", useUnmergedTree = true).performClick()
        compose.waitForIdle()
        assertEquals(body, webViews().single().loaded())
    }

    @Test
    fun aMemoryStopLongAfterTheSilentReloadReloadsSilentlyAgain() {
        // The app in the background for an hour, stopped for memory twice: no loop, so no notice (#1855 self-review).
        compose.setContent {
            SafeWebView(body, allowRemote = false, inlinePart = { null }, onOpenLink = {})
        }
        compose.waitForIdle()
        assertTrue(kill(webViews().single(), crashed = false))
        val second = webViews().single()

        ShadowSystemClock.advanceBy(Duration.ofMillis(SILENT_RELOAD_WINDOW_MS + 1))
        assertTrue(kill(second, crashed = false))

        compose.onNodeWithTag("message-html-gone", useUnmergedTree = true).assertDoesNotExist()
        val third = webViews().single()
        assertNotSame(second, third)
        assertEquals(body, third.loaded())
    }

    @Test
    fun newHtmlLoadsIntoTheSameView() {
        // "Load remote images" with a live renderer: the view stays, so the column doesn't jump (#1855 review).
        var html by mutableStateOf(body)
        compose.setContent {
            SafeWebView(html, allowRemote = false, inlinePart = { null }, onOpenLink = {})
        }
        compose.waitForIdle()
        val first = webViews().single()

        compose.runOnUiThread { html = quote }
        compose.waitForIdle()

        assertSame(first, webViews().single())
        assertEquals(quote, first.loaded())
    }

    @Test
    fun newHtmlArrivingJustAfterTheRendererDiedNeverReachesTheDeadView() {
        // "Load remote images" brings new HTML; the renderer died loading the old one, before the next frame.
        var html by mutableStateOf(body)
        compose.setContent {
            SafeWebView(html, allowRemote = false, inlinePart = { null }, onOpenLink = {})
        }
        compose.waitForIdle()
        val first = webViews().single()

        compose.runOnUiThread {
            first.webViewClient.onRenderProcessGone(first, detail(crashed = true))
            html = quote
        }
        compose.waitForIdle()

        assertTrue(shadowOf(first).wasDestroyCalled())
        assertEquals(body, first.loaded())
        val second = webViews().single()
        assertNotSame(first, second)
        assertEquals(quote, second.loaded())
    }

    @Test
    fun theBodyAndTheQuotedTextBothRecover() {
        // Two web views share one renderer, so both die together; each shows the notice and comes back.
        compose.setContent {
            Column {
                SafeWebView(body, allowRemote = false, inlinePart = { null }, onOpenLink = {})
                SafeWebView(quote, allowRemote = false, inlinePart = { null }, onOpenLink = {})
            }
        }
        compose.waitForIdle()
        val (bodyView, quoteView) = webViews()

        assertTrue(kill(bodyView))
        assertTrue(kill(quoteView))

        assertTrue(shadowOf(bodyView).wasDestroyCalled())
        assertTrue(shadowOf(quoteView).wasDestroyCalled())
        assertTrue(webViews().isEmpty())
        compose.onAllNodesWithTag("message-html-retry", useUnmergedTree = true).assertCountEquals(2)[0].performClick()
        compose.waitForIdle()
        compose.onNodeWithTag("message-html-retry", useUnmergedTree = true).performClick()
        compose.waitForIdle()
        assertEquals(listOf(body, quote), webViews().map { it.loaded() })
    }
}
