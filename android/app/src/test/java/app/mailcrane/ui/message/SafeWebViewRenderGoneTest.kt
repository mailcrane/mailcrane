package app.mailcrane.ui.message

import android.app.Application
import android.view.View
import android.view.ViewGroup
import android.webkit.WebView
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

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

    /** Kills [view]'s renderer, as the system does, on the main thread. Returns what the client answered. */
    private fun kill(view: WebView): Boolean {
        var handled = false
        compose.runOnUiThread { handled = view.webViewClient.onRenderProcessGone(view, null) }
        compose.waitForIdle()
        return handled
    }

    @Test
    fun theClientHandlesItAndHandsOverTheDeadView() {
        val gone = mutableListOf<WebView>()
        val client = SafeWebViewClient(inlinePart = { null }, onOpenLink = {}, onRenderGone = { gone += it })
        val view = WebView(compose.activity)
        // True: handled, so the app isn't killed with the renderer.
        assertTrue(client.onRenderProcessGone(view, null))
        assertEquals(1, gone.size)
        assertSame(view, gone.single())
        // Without a callback (the default) it's still handled.
        assertTrue(SafeWebViewClient(inlinePart = { null }, onOpenLink = {}).onRenderProcessGone(view, null))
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
    fun eachWebViewRecoversOnItsOwn() {
        // The body and its quoted text are two web views; only the one that died is replaced.
        compose.setContent {
            Column {
                SafeWebView(body, allowRemote = false, inlinePart = { null }, onOpenLink = {})
                SafeWebView(quote, allowRemote = false, inlinePart = { null }, onOpenLink = {})
            }
        }
        compose.waitForIdle()
        val (bodyView, quoteView) = webViews()
        assertEquals(quote, quoteView.loaded())

        assertTrue(kill(quoteView))

        assertTrue(shadowOf(quoteView).wasDestroyCalled())
        assertFalse(shadowOf(bodyView).wasDestroyCalled())
        assertSame(bodyView, webViews().single())
        compose.onNodeWithTag("message-html-retry", useUnmergedTree = true).performClick()
        compose.waitForIdle()
        val views = webViews()
        assertEquals(2, views.size)
        assertSame(bodyView, views[0])
        assertEquals(quote, views[1].loaded())
    }
}
