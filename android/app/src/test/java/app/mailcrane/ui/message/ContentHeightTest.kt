package app.mailcrane.ui.message

import android.app.Application
import android.view.View
import android.view.ViewGroup
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Text
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.AndroidComposeTestRule
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #1383 QA (row 16): when an HTML body draws taller than it was first measured, the lazy list gives its row the
 * new height, so the rows below start under the message instead of being drawn over it. Robolectric has no
 * renderer, so the test reports the drawn height the way the real draw does.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class ContentHeightTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @Before
    fun standInForTheRenderer() {
        ContentHeightWebView.reportsDraws = false
    }

    @After
    fun restoreTheRenderer() {
        ContentHeightWebView.reportsDraws = true
    }

    @Test
    fun aBodyThatDrawsTallerPushesTheNextRowDown() {
        compose.setContent {
            LazyColumn {
                item {
                    SafeWebView(
                        html = "<p>Lunch?</p>",
                        allowRemote = false,
                        inlinePart = { null },
                        onOpenLink = {},
                        modifier = Modifier.testTag(WEB),
                    )
                }
                item { Text("Next message", Modifier.testTag(NEXT)) }
            }
        }
        compose.waitForIdle()
        val density = compose.activity.resources.displayMetrics.density

        compose.runOnUiThread { webView().drew(DRAWN_PX) }
        compose.waitForIdle()

        val web = compose.onNodeWithTagBounds(WEB)
        val next = compose.onNodeWithTagBounds(NEXT)
        assertEquals((DRAWN_PX / density).dp.value, (web.bottom - web.top).value, 1f)
        assertTrue("next row starts at ${next.top}, under the body ending at ${web.bottom}", next.top >= web.bottom)
    }

    @Test
    fun aPageSizedToTheViewStopsGrowing() {
        show()
        // A 100vh page: every layout draws it the same 50 px taller than the view.
        repeat(6) { report(heightPx() + 50) }

        // 0 → 50, then the same overhang again keeps it at 50, the page's own content.
        assertEquals(50, heightPx())
    }

    @Test
    fun aPageThatGrowsWithTheViewShrinksBackToItsOwnContent() {
        show()
        // #1612 QA: a first draw before the picture loads, then a page that draws the view plus 593 px.
        report(200)
        repeat(6) { report(heightPx() + 593) }

        // 200 → 793, then the repeated 593 px overhang: the view is the page's own 593, not 1779.
        assertEquals(593, heightPx())
    }

    @Test
    fun aPageDrawnTwiceBeforeItsResizeKeepsItsWholeHeight() {
        show()
        report(300)
        // #1612 self-review: an 800 px page drawn twice in the 300 px view (a caret, a GIF frame) before the
        // resize lands: the same overhang in the same view is not a page that grows with it.
        val shown = heightPx()
        compose.runOnUiThread {
            webView().drew(800, viewHeight = shown)
            webView().drew(800, viewHeight = shown)
        }
        compose.waitForIdle()

        assertEquals(800, heightPx())
    }

    @Test
    fun picturesLoadingOneByOneKeepGrowingIt() {
        show()
        var drawn = 0
        // Twelve pictures of different heights, more than any fixed number of asks would allow.
        for (step in 1..12) {
            drawn += 10 + step
            report(drawn)
        }

        assertEquals(drawn, heightPx())
    }

    @Test
    fun picturesOfTheSameHeightKeepGrowingIt() {
        show()
        var drawn = 0
        for (step in 1..12) {
            drawn += 40
            report(drawn)
            // The draw after the resize: the page fits the view until the next picture loads.
            report(heightPx())
        }

        assertEquals(480, heightPx())
    }

    @Test
    fun aCardScrolledAwayAndBackKeepsItsHeight() {
        val list = LazyListState()
        compose.setContent {
            LazyColumn(state = list) {
                // A card: its header keeps it the list's first item while the body measures itself from 0.
                item {
                    Column {
                        Text("Sam, 09:12")
                        SafeWebView(
                            html = "<p>Lunch?</p>",
                            allowRemote = false,
                            inlinePart = { null },
                            onOpenLink = {},
                            modifier = Modifier.testTag(WEB),
                        )
                    }
                }
                item { Text("Next message", Modifier.testTag(NEXT)) }
                items(40) { Text("Row $it", Modifier.height(100.dp)) }
            }
        }
        compose.waitForIdle()
        // #1612 QA: a page that draws the view's height plus its own 293 px (short enough to leave
        // the next row on the 470 dp screen).
        report(200)
        repeat(4) { report(heightPx() + 293) }
        assertEquals(293, heightPx())

        compose.runOnUiThread { runBlocking { list.scrollToItem(30) } }
        compose.waitForIdle()
        compose.onNode(hasTestTag(WEB)).assertDoesNotExist()
        compose.runOnUiThread { runBlocking { list.scrollToItem(0) } }
        compose.waitForIdle()

        // Back at its height before any draw, the next row under it. The new view's first draw fits the view (its
        // picture not loaded yet), then the page draws twice that, as it grows with the view: it stays at 293.
        assertEquals(293, heightPx())
        assertTrue(compose.onNodeWithTagBounds(NEXT).top >= compose.onNodeWithTagBounds(WEB).bottom)
        report(heightPx())
        report(heightPx() + 293)
        assertEquals(293, heightPx())
    }

    private fun show() {
        compose.setContent {
            LazyColumn {
                item {
                    SafeWebView(
                        html = "<p>Lunch?</p>",
                        allowRemote = false,
                        inlinePart = { null },
                        onOpenLink = {},
                        modifier = Modifier.testTag(WEB),
                    )
                }
            }
        }
        compose.waitForIdle()
    }

    private fun report(px: Int) {
        val shown = heightPx()
        compose.runOnUiThread { webView().drew(px, viewHeight = shown) }
        compose.waitForIdle()
    }

    /** The height Compose gave the body, in px. */
    private fun heightPx(): Int {
        val bounds = compose.onNodeWithTagBounds(WEB)
        return Math.round((bounds.bottom - bounds.top).value * compose.activity.resources.displayMetrics.density)
    }

    private fun webView(): ContentHeightWebView = find(compose.activity.window.decorView)!!

    private fun find(view: View): ContentHeightWebView? =
        view as? ContentHeightWebView
            ?: (view as? ViewGroup)?.let { group ->
                (0 until group.childCount).firstNotNullOfOrNull { find(group.getChildAt(it)) }
            }

    private fun AndroidComposeTestRule<*, *>.onNodeWithTagBounds(tag: String) =
        onNode(hasTestTag(tag))
            .getUnclippedBoundsInRoot()

    private companion object {
        const val WEB = "web"
        const val NEXT = "next"

        // Taller than the first measure, but short enough that the next row is still on the (470 dp) screen.
        const val DRAWN_PX = 300
    }
}
