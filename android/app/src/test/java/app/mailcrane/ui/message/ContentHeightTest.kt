package app.mailcrane.ui.message

import android.app.Application
import android.os.Looper
import android.view.View
import android.view.ViewGroup
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.AndroidComposeTestRule
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.time.Duration

/**
 * #1383 and #1612 QA (row 16): an HTML body takes its page's height, growing and shrinking with it, and the lazy list
 * gives its row that height, so the rows below start under the message, with no blank under it. The web view is
 * measured WRAP_CONTENT, never at a height of its own. Robolectric has no renderer, so the test stands in for the
 * page's content height.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class ContentHeightTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun aBodyThatDrawsTallerPushesTheNextRowDown() {
        compose.setContent {
            LazyColumn {
                item { body() }
                item { Text("Next message", Modifier.testTag(NEXT)) }
            }
        }
        compose.waitForIdle()

        page(DRAWN_PX)

        assertEquals(DRAWN_PX, heightPx())
        val web = compose.onNodeWithTagBounds(WEB)
        val next = compose.onNodeWithTagBounds(NEXT)
        assertTrue("next row starts at ${next.top}, under the body ending at ${web.bottom}", next.top >= web.bottom)
    }

    @Test
    fun aPageLaidOutByTheViewSystemAloneStillSizesItsRow() {
        val list = LazyListState()
        compose.setContent {
            LazyColumn(state = list) {
                item {
                    Column {
                        Text("Sam, 09:12")
                        body()
                    }
                }
                item { Text("Next message", Modifier.testTag(NEXT)) }
            }
        }
        compose.waitForIdle()

        // #1612 QA, the log on vm1: the web view was measured and laid out at its page's 6061 px by the view system,
        // but Compose kept the row at the 0 px it first had, so a drag past that height dropped the card off the list.
        compose.runOnUiThread { webView().layOutByItselfForTest(DRAWN_PX) }
        settle()

        assertEquals(DRAWN_PX, heightPx())
        assertTrue(compose.onNodeWithTagBounds(NEXT).top >= compose.onNodeWithTagBounds(WEB).bottom)
    }

    @Test
    fun aBodyWhosePageGetsShorterShrinksItsRow() {
        show()
        page(800)
        assertEquals(800, heightPx())

        // #1612 QA: the cards kept a height far above their page's (screens of blank). The row follows the page down.
        page(240)

        assertEquals(240, heightPx())
    }

    @Test
    fun picturesLoadingOneByOneKeepGrowingIt() {
        show()
        var drawn = 0
        for (step in 1..12) {
            drawn += 10 + step
            page(drawn)
        }

        assertEquals(drawn, heightPx())
    }

    @Test
    fun aCardScrolledAwayAndBackStartsAtItsHeightUntilItsPageIsDrawn() {
        val list = LazyListState()
        compose.setContent {
            LazyColumn(state = list) {
                // A card: its header keeps it the list's first item while the body measures itself.
                item {
                    Column {
                        Text("Sam, 09:12")
                        body()
                    }
                }
                item { Text("Next message", Modifier.testTag(NEXT)) }
                items(40) { Text("Row $it", Modifier.height(100.dp)) }
            }
        }
        compose.waitForIdle()
        page(293)

        compose.runOnUiThread { runBlocking { list.scrollToItem(30) } }
        compose.waitForIdle()
        compose.onNode(hasTestTag(WEB)).assertDoesNotExist()
        compose.runOnUiThread { runBlocking { list.scrollToItem(0) } }
        compose.waitForIdle()

        // A new view, its page not drawn yet: the card holds the height it had, the next row under it.
        assertEquals(293, heightPx())
        assertTrue(compose.onNodeWithTagBounds(NEXT).top >= compose.onNodeWithTagBounds(WEB).bottom)
        // A first draw before its picture loads doesn't shrink it.
        page(100)
        assertEquals(293, heightPx())
        // Once the page reaches it, the view's own height rules again, down as well as up.
        page(293)
        page(150)
        assertEquals(150, heightPx())
    }

    @Test
    fun loadingRemoteImagesLetsTheCardGrowToTheirHeight() {
        var pageLoad by mutableIntStateOf(0)
        compose.setContent {
            LazyColumn {
                item { body(pageLoad) }
                item { Text("Next message", Modifier.testTag(NEXT)) }
            }
        }
        compose.waitForIdle()
        page(200)

        // #1612 QA, message 23: "Load remote images" loads the page again; its pictures make it taller.
        compose.runOnUiThread { pageLoad++ }
        compose.waitForIdle()
        page(120)
        assertEquals("held at its height while the page loads again", 200, heightPx())
        page(380)

        assertEquals(380, heightPx())
        assertTrue(compose.onNodeWithTagBounds(NEXT).top >= compose.onNodeWithTagBounds(WEB).bottom)
    }

    @Test
    fun aCardAttachedAgainKeepsItsHeightThroughItsZoomedOutLayouts() {
        val list = LazyListState()
        compose.setContent {
            LazyColumn(state = list) {
                item {
                    Column {
                        Text("Sam, 09:12")
                        body()
                    }
                }
                item { Text("Next message", Modifier.testTag(NEXT)) }
            }
        }
        compose.waitForIdle()
        page(200)

        // #1612 QA, the jump on row 17: a view the list attached again, its page already loaded, laid it out at the
        // zoomed-out overview scale first (33815 px, then 135261, for a 6061 px page). The row took those heights,
        // and shrinking back as the list's anchor threw the list 11 rows on.
        compose.runOnUiThread { webView().attachedAgainForTest() }
        lay(33815)
        assertEquals("held through the overview layout", 200, heightPx())
        lay(135261)
        assertEquals("held through the mixed one", 200, heightPx())
        lay(240)
        assertEquals("held until it settles", 200, heightPx())
        settle()

        assertEquals("then its own height", 240, heightPx())
        assertTrue(compose.onNodeWithTagBounds(NEXT).top >= compose.onNodeWithTagBounds(WEB).bottom)
    }

    @Test
    fun aPageThatKeepsChangingHeightSettlesAnyway() {
        show()
        page(200)

        // #1612 self-review: pictures loading one after another, each sooner than the settle time, held the card at
        // its old height for as long as they kept coming.
        compose.runOnUiThread { webView().attachedAgainForTest() }
        var px = 200
        repeat((MessageWebView.SETTLE_MAX_MS / 100).toInt() + 2) {
            px += 10
            lay(px)
            compose.runOnUiThread { shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(100)) }
            compose.waitForIdle()
        }

        assertEquals("its own height once the longest settle has passed", px, heightPx())
    }

    @Composable
    private fun body(pageLoad: Int = 0) =
        // The tag on a box around it: the height the card takes, placeholder included.
        Box(Modifier.testTag(WEB)) {
            SafeWebView(
                html = "<p>Lunch?</p>",
                allowRemote = false,
                inlinePart = { null },
                onOpenLink = {},
                pageLoad = pageLoad,
            )
        }

    private fun show() {
        compose.setContent { LazyColumn { item { body() } } }
        compose.waitForIdle()
    }

    /** The page now lays out [px] tall, as the renderer would report it, and the view settles. */
    private fun page(px: Int) {
        lay(px)
        settle()
    }

    /** The page lays out [px] tall, the view not yet settled. */
    private fun lay(px: Int) {
        compose.runOnUiThread { webView().contentHeightForTest = px }
        compose.waitForIdle()
    }

    /** The time a view takes to settle passes with no new layout. */
    private fun settle() {
        compose.runOnUiThread { shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(MessageWebView.SETTLE_MS)) }
        compose.waitForIdle()
    }

    /** The height Compose gave the body, in px. */
    private fun heightPx(): Int {
        val bounds = compose.onNodeWithTagBounds(WEB)
        return Math.round((bounds.bottom - bounds.top).value * compose.activity.resources.displayMetrics.density)
    }

    private fun webView(): MessageWebView = find(compose.activity.window.decorView)!!

    private fun find(view: View): MessageWebView? =
        view as? MessageWebView
            ?: (view as? ViewGroup)?.let { group ->
                (0 until group.childCount).firstNotNullOfOrNull { find(group.getChildAt(it)) }
            }

    private fun AndroidComposeTestRule<*, *>.onNodeWithTagBounds(tag: String) =
        onNode(hasTestTag(tag))
            .getUnclippedBoundsInRoot()

    private companion object {
        const val WEB = "web"
        const val NEXT = "next"

        // Short enough that the next row is still on the (470 dp) screen.
        const val DRAWN_PX = 300
    }
}
