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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.AndroidComposeTestRule
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.unit.dp
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.Priority
import app.mailcrane.ui.theme.MailcraneTheme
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
        // A first layout before its page is drawn doesn't shrink it.
        page(100)
        assertEquals(293, heightPx())
        // Once the page is drawn, the view's own height rules again, down as well as up.
        drawn()
        page(150)
        assertEquals(150, heightPx())
    }

    @Test
    fun aCardScrolledBackWhosePageLoadsSlowlyKeepsItsHeightUntilItIsDrawn() {
        val list = scrolledAwayAndBack(200)

        // #1612 QA at 6699db5, the jump on row 17 scrolling back: the new view's page took longer to load than the
        // settle time, so the card settled on its empty page and took the zoomed-out layouts that came after it.
        lay(10)
        compose.runOnUiThread {
            shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(4 * MessageWebView.SETTLE_MS))
        }
        compose.waitForIdle()
        assertEquals("held while its page loads", 200, heightPx())
        lay(33815)
        assertEquals("held through the overview layout", 200, heightPx())
        lay(135261)
        assertEquals("held through the mixed one", 200, heightPx())
        drawn()
        lay(240)
        assertEquals("held until it settles after it's drawn", 200, heightPx())
        settle()

        assertEquals("then its own height", 240, heightPx())
        assertEquals("the list didn't move", 0, list.firstVisibleItemIndex)
        assertTrue(compose.onNodeWithTagBounds(NEXT).top >= compose.onNodeWithTagBounds(WEB).bottom)
    }

    @Test
    fun aCardWhosePageIsNeverDrawnTakesItsOwnHeightAfterAWhile() {
        scrolledAwayAndBack(200)

        lay(240)
        compose.runOnUiThread {
            shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(MessageWebView.DRAW_MAX_MS))
        }
        compose.waitForIdle()
        assertEquals("still held when the wait ends", 200, heightPx())
        // It then settles as any attached view does, not on whatever its last layout was.
        settle()

        assertEquals("a stuck renderer doesn't hold it for ever", 240, heightPx())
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
        drawn()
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
    fun aCardComposedAheadOfTimeIsHeldThroughItsLayoutsOnceItIsOnScreen() {
        show()
        page(200)

        // #1612 QA at d1531fe, logcat: the list composed the card ahead of time and its view was attached with no
        // width; its page was drawn there and it settled at once, so 13 s later, on screen, it took the zoomed-out
        // layouts (39329 px, then 157317, for a 7023 px page) and the list jumped.
        compose.runOnUiThread {
            webView().offScreenForTest = true
            webView().attachedAgainForTest()
            webView().loadingAtKnownHeight()
        }
        drawn()
        compose.runOnUiThread {
            shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(4 * MessageWebView.SETTLE_MAX_MS))
        }
        compose.waitForIdle()
        compose.runOnUiThread { webView().offScreenForTest = false }
        lay(39329)
        assertEquals("held through the overview layout once on screen", 200, heightPx())
        lay(157317)
        assertEquals("held through the mixed one", 200, heightPx())
        lay(240)
        assertEquals("held until it settles", 200, heightPx())
        settle()

        assertEquals("then its own height", 240, heightPx())
    }

    @Test
    fun aCardAttachedAgainAtItsOldSizeStillSettles() {
        show()
        page(200)

        // #1612 self-review: attached again with nothing to lay it out, a view never placed would settle for ever, its
        // card held at the old height and every new height unreported.
        compose.runOnUiThread {
            webView().pageHeightUnseenForTest(240)
            webView().offScreenForTest = true
            webView().offScreenForTest = false
            webView().attachedAgainForTest()
        }
        compose.waitForIdle()
        compose.runOnUiThread {
            shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(MessageWebView.SETTLE_MAX_MS))
        }
        compose.waitForIdle()

        assertEquals("laid out on screen and settled", 240, heightPx())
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

    /**
     * #2225 QA: a new page says it has its height only once it's drawn and that height has had the settle time to
     * reach the list, so a conversation doesn't count the cards below it as seen while it has none. A page that
     * had a height, back on screen, says so at once: it's held at that height.
     */
    @Test
    fun aNewPageIsLaidOutOnlyOnceDrawn() {
        val laidOut = mutableListOf<LaidOut>()
        val list = LazyListState()
        // As [scrolledAwayAndBack] lays a card out: a header over the page, the rows of the conversation below.
        compose.setContent {
            LazyColumn(state = list) {
                item {
                    Column {
                        Text("Sam, 09:12")
                        body(onLaidOut = { laidOut += it })
                    }
                }
                item { Text("Next message", Modifier.testTag(NEXT)) }
                items(40) { Text("Row $it", Modifier.height(100.dp)) }
            }
        }
        compose.waitForIdle()
        page(DRAWN_PX)
        assertEquals("settled, but its page not drawn yet", LaidOut.PENDING, laidOut.last())

        drawn()
        assertEquals("drawn, its height not yet through to the list", LaidOut.PENDING, laidOut.last())
        timePasses(MessageWebView.SETTLE_MS)
        assertEquals("drawn and settled", LaidOut.DONE, laidOut.last())

        // Scrolled away and back (#2225 QA): the list keeps its saved height, so it's held at it at once.
        compose.runOnUiThread { runBlocking { list.scrollToItem(30) } }
        compose.waitForIdle()
        compose.onNode(hasTestTag(WEB)).assertDoesNotExist()
        laidOut.clear()
        compose.runOnUiThread { runBlocking { list.scrollToItem(0) } }
        compose.waitForIdle()
        assertEquals("back at the height it had", DRAWN_PX, heightPx())
        assertEquals("back, at the height it had", listOf(LaidOut.DONE), laidOut.distinct())
    }

    /**
     * #2225 review: a new page saves its heights as it loads, so one scrolled away before it's drawn comes back held at
     * that partial height. It isn't laid out at once at it, only once its page is drawn. Without the fix it said it had
     * its height at once, and the cards below counted as seen at places its page then pushed them down from.
     */
    @Test
    fun aPageScrolledAwayBeforeItsDrawIsLaidOutOnlyOnceDrawn() {
        val laidOut = mutableListOf<LaidOut>()
        val list = LazyListState()
        compose.setContent {
            LazyColumn(state = list) {
                item {
                    Column {
                        Text("Sam, 09:12")
                        body(onLaidOut = { laidOut += it })
                    }
                }
                items(40) { Text("Row $it", Modifier.height(100.dp)) }
            }
        }
        compose.waitForIdle()
        page(DRAWN_PX / 2)
        assertEquals("its page still loading", LaidOut.PENDING, laidOut.last())

        compose.runOnUiThread { runBlocking { list.scrollToItem(30) } }
        compose.waitForIdle()
        compose.onNode(hasTestTag(WEB)).assertDoesNotExist()
        laidOut.clear()
        compose.runOnUiThread { runBlocking { list.scrollToItem(0) } }
        compose.waitForIdle()
        assertEquals("back at a height from before its draw", listOf(LaidOut.PENDING), laidOut.distinct())
        drawn()
        throughToTheList()
        assertEquals("its page drawn", LaidOut.DONE, laidOut.last())

        // Drawn now: scrolled away and back again, it's laid out at once at the height it had.
        compose.runOnUiThread { runBlocking { list.scrollToItem(30) } }
        compose.waitForIdle()
        laidOut.clear()
        compose.runOnUiThread { runBlocking { list.scrollToItem(0) } }
        compose.waitForIdle()
        assertEquals("back after its draw", listOf(LaidOut.DONE), laidOut.distinct())
    }

    /**
     * #2225 self-review: a trusted sender's card that comes back on screen with its images held again loads a page
     * shorter than the height it had with them, so it isn't laid out at once at that height; only once its page is
     * drawn. Without the fix it said it had its height at once, and the cards below counted as seen at places they
     * didn't keep.
     */
    @Test
    fun aPageBackWithItsImagesHeldIsLaidOutOnlyOnceDrawn() {
        val laidOut = mutableListOf<LaidOut>()
        var remote by mutableStateOf(true)
        val list = LazyListState()
        compose.setContent {
            LazyColumn(state = list) {
                item {
                    Column {
                        Text("Sam, 09:12")
                        body(allowRemote = remote, onLaidOut = { laidOut += it })
                    }
                }
                items(40) { Text("Row $it", Modifier.height(100.dp)) }
            }
        }
        compose.waitForIdle()
        page(DRAWN_PX)
        drawn()
        throughToTheList()
        assertEquals("drawn with its images", LaidOut.DONE, laidOut.last())

        compose.runOnUiThread { runBlocking { list.scrollToItem(30) } }
        compose.waitForIdle()
        compose.onNode(hasTestTag(WEB)).assertDoesNotExist()
        remote = false
        laidOut.clear()
        compose.runOnUiThread { runBlocking { list.scrollToItem(0) } }
        compose.waitForIdle()
        assertEquals("back with its images held", listOf(LaidOut.PENDING), laidOut.distinct())
        drawn()
        throughToTheList()
        assertEquals("its page without them drawn", LaidOut.DONE, laidOut.last())
    }

    /** A drawn page's view settles, then its height has the settle time to reach the list. */
    private fun throughToTheList() {
        timePasses(MessageWebView.SETTLE_MS)
        timePasses(MessageWebView.SETTLE_MS)
    }

    /**
     * #2225 QA, #2272: a page never drawn (a stuck renderer, or a sender's page that never finishes) doesn't hold the
     * cards below it for ever: it's timed out after the longest wait. It isn't laid out until its page shows (its first
     * frame on screen), then settles: a height alone (a view loading new HTML keeps the old page's; a page can lay out
     * at a pixel and never paint) isn't the message shown. Without the fix it was laid out after the wait, with none.
     */
    @Test
    fun aPageNeverDrawnIsTimedOutUntilItShows() {
        val laidOut = mutableListOf<LaidOut>()
        compose.setContent { LazyColumn { item { body(onLaidOut = { laidOut += it }) } } }
        compose.waitForIdle()
        assertEquals(LaidOut.PENDING, laidOut.last())
        timePasses(MessageWebView.DRAW_MAX_MS)
        assertEquals("not drawn in time, no height", LaidOut.TIMED_OUT, laidOut.last())
        timePasses(MessageWebView.DRAW_MAX_MS)
        assertEquals("never drawn, never a height: never laid out", LaidOut.TIMED_OUT, laidOut.last())

        page(DRAWN_PX)
        assertEquals("a height alone isn't the page shown", LaidOut.TIMED_OUT, laidOut.last())
        // Its text shows, though its page still isn't drawn (a slow remote image): laid out once its height, which
        // came before the frame and doesn't change, has settled, so the list has it first (#2272 self-review).
        committed()
        assertEquals("not before the list has its height", LaidOut.TIMED_OUT, laidOut.last())
        timePasses(MessageWebView.SETTLE_MS)
        assertEquals("shown", LaidOut.DONE, laidOut.last())
        drawn()
        throughToTheList()
        assertEquals("drawn at last", LaidOut.DONE, laidOut.last())
    }

    /**
     * #2272 review: a timed-out page whose first frame is on screen with no height (the card's header alone) isn't
     * the message shown; it is once a layout of it has a height, and that has settled.
     */
    @Test
    fun aPageShownWithNoHeightIsTimedOutUntilItHasOne() {
        val laidOut = mutableListOf<LaidOut>()
        compose.setContent { LazyColumn { item { body(onLaidOut = { laidOut += it }) } } }
        compose.waitForIdle()
        timePasses(MessageWebView.DRAW_MAX_MS)
        committed()
        timePasses(MessageWebView.SETTLE_MS)
        assertEquals("a frame with no height isn't the page shown", LaidOut.TIMED_OUT, laidOut.last())
        page(DRAWN_PX)
        assertEquals("not before the list has its height", LaidOut.TIMED_OUT, laidOut.last())
        timePasses(MessageWebView.SETTLE_MS)
        assertEquals("shown", LaidOut.DONE, laidOut.last())
    }

    /** #2272: a page not drawn in time but drawn later is laid out then, with no restart. */
    @Test
    fun aPageDrawnAfterTheLongestWaitIsLaidOutThen() {
        var laidOut: LaidOut? = null
        compose.setContent {
            SafeWebView(html = "<p>Lunch?</p>", allowRemote = false, inlinePart = { null }, onOpenLink = {}) {
                laidOut = it
            }
        }
        compose.waitForIdle()
        timePasses(MessageWebView.DRAW_MAX_MS)
        assertEquals(LaidOut.TIMED_OUT, laidOut)
        drawn()
        throughToTheList()
        assertEquals(LaidOut.DONE, laidOut)
    }

    /**
     * #2272: a page that shows before the longest wait ends (3,000 px of text, its images still loading) waits for its
     * draw until then, as any page does, and is laid out at that height once the wait ends and it has settled.
     */
    @Test
    fun aPageShownButNotDrawnIsLaidOutWhenTheWaitEnds() {
        val laidOut = mutableListOf<LaidOut>()
        compose.setContent { LazyColumn { item { body(onLaidOut = { laidOut += it }) } } }
        compose.waitForIdle()
        committed()
        page(3_000)
        assertEquals("shown, but not drawn", LaidOut.PENDING, laidOut.last())
        timePasses(MessageWebView.DRAW_MAX_MS)
        timePasses(MessageWebView.SETTLE_MS)
        assertEquals(LaidOut.DONE, laidOut.last())
    }

    /**
     * #2225 review: a trusted sender's held page, released once its card is seen, loads again with its images and
     * grows with them. It isn't laid out until that page is drawn, so the cards below it aren't counted as seen at
     * places they won't keep. Without the fix it stayed laid out through the reload.
     */
    @Test
    fun aPageLoadedAgainIsLaidOutOnlyOnceDrawn() {
        val laidOut = mutableListOf<LaidOut>()
        var pageLoad by mutableIntStateOf(0)
        compose.setContent {
            LazyColumn {
                item {
                    SafeWebView(
                        html = "<p>Lunch?</p>",
                        allowRemote = false,
                        inlinePart = { null },
                        onOpenLink = {},
                        pageLoad = pageLoad,
                        onLaidOut = { laidOut += it },
                    )
                }
            }
        }
        compose.waitForIdle()
        page(DRAWN_PX)
        drawn()
        throughToTheList()
        assertEquals("the first page, drawn", LaidOut.DONE, laidOut.last())

        pageLoad = 1
        compose.waitForIdle()
        assertEquals("loading again, with its images", LaidOut.PENDING, laidOut.last())
        drawn()
        assertEquals("drawn, its new height not yet through to the list", LaidOut.PENDING, laidOut.last())
        // The view settles first (#2225 self-review: up to SETTLE_MAX_MS after the draw), and only then its height
        // has the settle time to reach the list.
        timePasses(MessageWebView.SETTLE_MS)
        assertEquals("settled, its height not yet through to the list", LaidOut.PENDING, laidOut.last())
        timePasses(MessageWebView.SETTLE_MS)
        assertEquals("drawn and settled", LaidOut.DONE, laidOut.last())

        // A reload that's never drawn doesn't hold the cards below for ever (#2272): timed out, since the height it
        // has is the one held for it, not its own.
        pageLoad = 2
        compose.waitForIdle()
        assertEquals(LaidOut.PENDING, laidOut.last())
        timePasses(MessageWebView.DRAW_MAX_MS)
        assertEquals(LaidOut.TIMED_OUT, laidOut.last())
    }

    /**
     * #2225 review: opening an HTML body's quote holds the card (and so the cards below it) as not laid out until the
     * quote's page is drawn too; a closed quote has nothing to wait for. Without the fix the quote's page said nothing.
     */
    @Test
    fun aCardWithItsQuoteOpenIsLaidOutOnlyOnceBothPagesAre() {
        val laidOut = mutableListOf<LaidOut>()
        var quoteShown by mutableStateOf(false)
        val body =
            MessageBody.Html(
                html = "<p>Thanks!</p>",
                remoteBlocked = 0u,
                trackersRemoved = 0u,
                trackers = emptyList(),
                links = emptyList(),
                quotedHtml = "<blockquote>older</blockquote>",
            )
        val state = MessageState.Ready(quoting(body), remoteAllowed = false)
        compose.setContent {
            MailcraneTheme {
                LazyColumn {
                    item {
                        MessageBodyContent(
                            state = state,
                            headerExpanded = false,
                            onToggleHeader = {},
                            quoteShown = quoteShown,
                            onToggleQuote = {},
                            onLoadRemoteImages = {},
                            inlinePart = { null },
                            onOpenLink = {},
                            onUnsubscribe = {},
                            unsubscribeEmail = null,
                            unsubscribeSending = false,
                            onUnsnooze = {},
                            onBodyLaidOut = { laidOut += it },
                        )
                    }
                }
            }
        }
        compose.waitForIdle()
        assertEquals("its page not drawn yet", LaidOut.PENDING, laidOut.last())
        val main = webView()
        compose.runOnUiThread { main.pageDrawn() }
        compose.waitForIdle()
        throughToTheList()
        assertEquals("its page drawn, the quote closed", LaidOut.DONE, laidOut.last())

        quoteShown = true
        compose.waitForIdle()
        assertEquals("the quote opened, its page not drawn yet", LaidOut.PENDING, laidOut.last())
        val quote = webViews().single { it !== main }
        compose.runOnUiThread { quote.pageDrawn() }
        compose.waitForIdle()
        throughToTheList()
        assertEquals("both pages drawn", LaidOut.DONE, laidOut.last())

        quoteShown = false
        compose.waitForIdle()
        quoteShown = true
        compose.waitForIdle()
        assertEquals("opened again: a new page for the quote", LaidOut.PENDING, laidOut.last())
        quoteShown = false
        compose.waitForIdle()
        assertEquals("closed before it was drawn", LaidOut.DONE, laidOut.last())
    }

    private fun quoting(body: MessageBody) =
        MessageDetail(
            priority = Priority.NORMAL,
            id = 1,
            folderId = 7,
            from = MessageAddress("Ben", "ben@example.org"),
            to = listOf(MessageAddress("Me", "me@example.org")),
            cc = emptyList(),
            date = 1_764_700_000,
            subject = "Re: Lunch",
            isSeen = true,
            isFlagged = false,
            body = body,
            attachments = emptyList(),
        )

    /** [ms] pass, on the compose clock and the main looper alike. */
    private fun timePasses(ms: Long) {
        compose.mainClock.advanceTimeBy(ms + 16)
        compose.runOnUiThread { shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(ms + 16)) }
        compose.waitForIdle()
    }

    @Composable
    private fun body(
        pageLoad: Int = 0,
        allowRemote: Boolean = false,
        onLaidOut: (LaidOut) -> Unit = {},
    ) {
        // The tag on a box around it: the height the card takes, placeholder included.
        Box(Modifier.testTag(WEB)) {
            SafeWebView(
                html = "<p>Lunch?</p>",
                allowRemote = allowRemote,
                inlinePart = { null },
                onOpenLink = {},
                pageLoad = pageLoad,
                onLaidOut = onLaidOut,
            )
        }
    }

    /** A card whose page was [px] tall, scrolled off the list and back: a new view, its page loading again. */
    private fun scrolledAwayAndBack(px: Int): LazyListState {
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
                items(40) { Text("Row $it", Modifier.height(100.dp)) }
            }
        }
        compose.waitForIdle()
        page(px)
        compose.runOnUiThread { runBlocking { list.scrollToItem(30) } }
        compose.waitForIdle()
        compose.onNode(hasTestTag(WEB)).assertDoesNotExist()
        compose.runOnUiThread { runBlocking { list.scrollToItem(0) } }
        compose.waitForIdle()
        assertEquals("starts at the height it had", px, heightPx())
        return list
    }

    /** The page loaded last shows, as the web view's client reports its first frame committed. */
    private fun committed() {
        compose.runOnUiThread { webView().pageCommitted() }
        compose.waitForIdle()
    }

    /** The page loaded last is drawn, as the web view's visual state callback reports it. */
    private fun drawn() {
        compose.runOnUiThread { webView().pageDrawn() }
        compose.waitForIdle()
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

    private fun webViews(): List<MessageWebView> = findAll(compose.activity.window.decorView)

    private fun findAll(view: View): List<MessageWebView> =
        (view as? MessageWebView)?.let { listOf(it) }
            ?: (view as? ViewGroup)?.let { group ->
                (0 until group.childCount).flatMap { findAll(group.getChildAt(it)) }
            }
            ?: emptyList()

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
