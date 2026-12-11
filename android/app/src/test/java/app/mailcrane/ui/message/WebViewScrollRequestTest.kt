package app.mailcrane.ui.message

import android.accessibilityservice.AccessibilityServiceInfo
import android.app.Application
import android.content.pm.ResolveInfo
import android.graphics.Rect
import android.view.View
import android.view.ViewGroup
import android.view.accessibility.AccessibilityManager
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Text
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * #1612 QA: in a conversation, one slow drag on a tall HTML card skipped the rest of it. The web view (Chromium, or
 * its accessibility tree) asks for a rectangle of its page to be shown, and Compose turns that into a scroll of the
 * list. In touch mode the list moves only by the user's hand; with TalkBack's touch exploration on, or a keyboard
 * moving focus, a request still scrolls, so the link focus moves to comes on screen. Robolectric has no renderer, so the test makes the request itself.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class WebViewScrollRequestTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val list = LazyListState()

    @Test
    fun aTallCardScrolledIntoDoesNotJumpWhenItsPageAsksToBeShown() {
        showScrolledIntoTheCard()
        touched()
        val before = list.firstVisibleItemIndex to list.firstVisibleItemScrollOffset

        askForPageBottom()

        val after = list.firstVisibleItemIndex to list.firstVisibleItemScrollOffset
        assertEquals("the list stays where the hand left it", before, after)
    }

    @Test
    fun withTouchExplorationOnTheRequestStillScrolls() {
        shadowOf(compose.activity.getSystemService(AccessibilityManager::class.java)).setTouchExplorationEnabled(true)
        showScrolledIntoTheCard()
        touched()
        val before = list.firstVisibleItemIndex to list.firstVisibleItemScrollOffset

        askForPageBottom()

        assertNotEquals(before, list.firstVisibleItemIndex to list.firstVisibleItemScrollOffset)
    }

    @Test
    fun withSwitchAccessOnTheRequestStillScrolls() {
        // #1612 review: Switch Access and Voice Access move focus in touch mode with touch exploration off.
        enableService(installed = true)
        showScrolledIntoTheCard()
        touched()
        val before = list.firstVisibleItemIndex to list.firstVisibleItemScrollOffset

        askForPageBottom()

        assertNotEquals(before, list.firstVisibleItemIndex to list.firstVisibleItemScrollOffset)
    }

    @Test
    fun aTestsUiAutomationAloneDoesNotScroll() {
        // uiautomator reading the page is what made it ask to be shown (QA's row 17), so it mustn't let it scroll.
        enableService(installed = false)
        showScrolledIntoTheCard()
        touched()
        val before = list.firstVisibleItemIndex to list.firstVisibleItemScrollOffset

        askForPageBottom()

        assertEquals(before, list.firstVisibleItemIndex to list.firstVisibleItemScrollOffset)
    }

    @Test
    fun aKeyboardMovingFocusStillScrolls() {
        showScrolledIntoTheCard()
        assertFalse("a keyboard leaves touch mode", webView().isInTouchMode)
        val before = list.firstVisibleItemIndex to list.firstVisibleItemScrollOffset

        askForPageBottom()

        assertNotEquals(before, list.firstVisibleItemIndex to list.firstVisibleItemScrollOffset)
    }

    /** An accessibility service is on: an installed one (resolve info), or a UiAutomation, which has none. */
    private fun enableService(installed: Boolean) {
        val service = AccessibilityServiceInfo()
        if (installed) {
            val field = AccessibilityServiceInfo::class.java.getDeclaredField("mResolveInfo")
            field.isAccessible = true
            field.set(service, ResolveInfo())
        }
        val manager = shadowOf(compose.activity.getSystemService(AccessibilityManager::class.java))
        manager.setEnabled(true)
        manager.setEnabledAccessibilityServiceList(listOf(service))
    }

    /**
     * The window goes into touch mode, as the user's first touch puts it. Since API 34 the window manager makes the
     * switch, which Robolectric doesn't pass on to a window already shown, so the test sets the flag every view in the
     * window reads.
     */
    private fun touched() {
        compose.runOnUiThread {
            val attachInfo = View::class.java.getDeclaredField("mAttachInfo")
            attachInfo.isAccessible = true
            val info = attachInfo.get(webView())!!
            val inTouchMode = info.javaClass.getDeclaredField("mInTouchMode")
            inTouchMode.isAccessible = true
            inTouchMode.setBoolean(info, true)
        }
        compose.waitForIdle()
        assertTrue(webView().isInTouchMode)
    }

    private fun showScrolledIntoTheCard() {
        compose.setContent {
            LazyColumn(state = list) {
                item {
                    Column {
                        Text("Sam, 09:12")
                        SafeWebView(html = "<p>Lunch?</p>", allowRemote = false, inlinePart = { null }, onOpenLink = {})
                    }
                }
                items(20) { Text("Row $it", Modifier.height(100.dp)) }
            }
        }
        compose.waitForIdle()
        compose.runOnUiThread { webView().contentHeightForTest = PAGE_PX }
        compose.waitForIdle()
        // The card's top scrolled off, its paragraphs filling the screen.
        compose.runOnUiThread { runBlocking { list.scrollToItem(0, 400) } }
        compose.waitForIdle()
    }

    /** The page asks for a rectangle near its bottom to be shown, both ways a web view can. */
    private fun askForPageBottom() {
        compose.runOnUiThread {
            val view = webView()
            val bottom = Rect(0, PAGE_PX - 200, view.width, PAGE_PX - 100)
            view.requestRectangleOnScreen(bottom, true)
            view.parent.requestChildRectangleOnScreen(view, Rect(bottom), true)
        }
        compose.waitForIdle()
    }

    private fun webView(): MessageWebView = find(compose.activity.window.decorView)!!

    private fun find(view: View): MessageWebView? =
        view as? MessageWebView
            ?: (view as? ViewGroup)?.let { group ->
                (0 until group.childCount).firstNotNullOfOrNull { find(group.getChildAt(it)) }
            }

    private companion object {
        // Several screens tall, as message 3 of "Long thread for scrolling back".
        const val PAGE_PX = 4000
    }
}
