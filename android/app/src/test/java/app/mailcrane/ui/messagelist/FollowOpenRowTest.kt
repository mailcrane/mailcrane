package app.mailcrane.ui.messagelist

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.core.ThreadSummary
import app.mailcrane.ui.conversation.ConversationContent
import app.mailcrane.ui.conversation.FOLD_ROW
import app.mailcrane.ui.folders.markedMessages
import app.mailcrane.ui.mailLayoutFor
import app.mailcrane.ui.search.SearchContent
import app.mailcrane.ui.search.SearchState
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.time.ZonedDateTime

/**
 * #2324: with the reader beside the list, J and K open the next or previous message and the list scrolls so the
 * open message's row shows whole, under the pinned date header; a row already on screen never moves the list.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB-w900dp-h600dp")
class FollowOpenRowTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val now = ZonedDateTime.now().toEpochSecond()

    private fun message(id: Long) =
        MessageSummary(
            priority = Priority.NORMAL,
            id = id,
            fromName = "Sender $id",
            fromAddr = "sender$id@example.org",
            subject = "Subject $id",
            snippet = "",
            date = now - id,
            isSeen = true,
            isFlagged = false,
            hasAttachments = false,
        )

    /** Far more rows than fit in a 600 dp window: all from today, under one date header. */
    private val messages = (1L..40L).map(::message)

    private fun thread(
        id: Long,
        count: UInt = 1u,
    ) = ThreadSummary(
        threadId = 1000 + id,
        subject = "Subject $id",
        participants = listOf("Sender $id"),
        messageCount = count,
        unreadCount = 0u,
        lastDate = now - id,
        hasAttachments = false,
        isFlagged = false,
        newestMessageId = id,
    )

    private var shown by mutableStateOf<Long?>(1)

    private lateinit var listState: LazyListState

    private var listContent by mutableStateOf(MessageListState(messages = messages, isLoading = false))

    /** The core's answer to "which conversation is each open message in" (#2336), by message id. */
    private var threadOf: Map<Long, Long> = emptyMap()

    /** Open messages set directly, when the test opens more than one; else the one [shown]. */
    private var openSet by mutableStateOf<Set<Long>?>(null)

    private fun showList(state: MessageListState = MessageListState(messages = messages, isLoading = false)) {
        listContent = state
        compose.setContent {
            MailcraneTheme {
                val layout = mailLayoutFor(LocalConfiguration.current.screenWidthDp.dp)
                listState = rememberLazyListState()
                MessageListContent(
                    state = listContent,
                    title = "Inbox",
                    snackbar = SnackbarHostState(),
                    onRefresh = {},
                    onLoadMore = {},
                    listState = listState,
                    openMessageIds = openSet ?: markedMessages(layout, shown, shown),
                    openThreadIdsOf = { ids -> ids.mapNotNull { threadOf[it] }.toSet() },
                )
            }
        }
        compose.waitForIdle()
    }

    private fun row(id: Long) = compose.onNodeWithContentDescription("From Sender $id", substring = true)

    private fun position() =
        compose.runOnIdle { listState.firstVisibleItemIndex to listState.firstVisibleItemScrollOffset }

    /** J or K: the reader shows another message. */
    private fun open(id: Long) {
        compose.runOnIdle { shown = id }
        compose.waitForIdle()
    }

    /**
     * The row with [key] is laid out whole, inside the viewport and below any date header pinned over the top (one
     * at the top edge, the first visible item itself too): the oracle is the layout itself, not [rowFollow].
     */
    private fun assertWholeInList(key: Any) {
        compose.runOnIdle {
            val info = listState.layoutInfo
            val item = info.visibleItemsInfo.firstOrNull { it.key == key }
            checkNotNull(item) { "row $key not on screen" }
            val pinned =
                info.visibleItemsInfo
                    .filter { it.contentType == "header" && it.offset <= info.viewportStartOffset }
                    .maxOfOrNull { it.offset + it.size } ?: info.viewportStartOffset
            assertTrue("row $key under the pinned header", item.offset >= pinned)
            assertTrue("row $key cut off at the bottom", item.offset + item.size <= info.viewportEndOffset)
        }
    }

    /** Wholly on screen: nothing of it clipped away by the list. */
    private fun SemanticsNodeInteraction.assertWhole() {
        assertIsDisplayed()
        val clipped = fetchSemanticsNode().boundsInRoot
        val whole = getUnclippedBoundsInRoot()
        assertEquals(whole.top.value, with(compose.density) { clipped.top.toDp().value }, 0.5f)
        assertEquals(whole.bottom.value, with(compose.density) { clipped.bottom.toDp().value }, 0.5f)
    }

    @Test
    fun jFifteenTimesShowsTheSixteenthRowAndKBackShowsTheFirst() {
        showList()
        row(1).assertIsSelected()
        for (id in 2L..16L) open(id)
        assertWholeInList(16L)
        row(16).assertIsDisplayed().assertIsSelected()
        for (id in 15L downTo 1L) open(id)
        assertWholeInList(1L)
        row(1).assertIsDisplayed().assertIsSelected()
    }

    @Test
    fun aRowFarOffScreenIsShownToo() {
        showList()
        open(40)
        assertWholeInList(40L)
        open(2)
        assertWholeInList(2L)
    }

    @Test
    fun openingARowOnScreenDoesntMoveTheList() {
        showList()
        open(10)
        val before = position()
        val onScreen =
            compose.runOnIdle {
                val info = listState.layoutInfo
                info.visibleItemsInfo
                    .filter {
                        it.contentType == "message" && it.offset > 200 && it.offset + it.size < info.viewportEndOffset
                    }.map { it.key as Long }
            }
        assertTrue(onScreen.size >= 2)
        for (id in onScreen) {
            open(id)
            assertEquals(before, position())
        }
    }

    @Test
    fun aMessageNotInTheListLeavesItWhereItIs() {
        showList()
        open(12)
        val before = position()
        // An older page not loaded yet, or a message opened from search.
        open(999)
        assertEquals(before, position())
    }

    @Test
    fun theThreadsViewFollowsByThreadRow() {
        showList(
            MessageListState(
                messages = messages,
                isLoading = false,
                grouped = true,
                threads = messages.map { thread(it.id) },
            ),
        )
        for (id in 2L..16L) open(id)
        assertWholeInList("t1016")
        row(16).assertIsSelected()
        for (id in 15L downTo 1L) open(id)
        assertWholeInList("t1001")
    }

    @Test
    @Config(qualifiers = "w360dp-h800dp")
    fun inOnePaneTheListDoesntMove() {
        showList()
        open(30)
        assertEquals(0, compose.runOnIdle { listState.firstVisibleItemIndex })
    }

    @Test
    fun theThreadsViewFollowsALongerConversationByItsNewestMessage() {
        // #2324 review: each row a conversation of three, J landing on its newest message.
        showList(
            MessageListState(
                messages = messages,
                isLoading = false,
                grouped = true,
                threads = messages.map { thread(it.id, count = 3u) },
            ),
        )
        for (id in 2L..16L) open(id)
        assertWholeInList("t1016")
        for (id in 15L downTo 1L) open(id)
        assertWholeInList("t1001")
    }

    /** The conversation of three (#2336): messages 20, 21 and 22, its newest 20; every other message alone. */
    private val longThread = 2000L

    private val longMembers = listOf(20L, 21L, 22L)

    private fun mixedThreads(withLong: Boolean = true) =
        messages.mapNotNull {
            when {
                it.id == 20L -> if (withLong) thread(20, count = 3u).copy(threadId = longThread) else null
                it.id in longMembers -> null
                else -> thread(it.id)
            }
        }

    /** The thread each message is in, from the setup above, never from the lookup under test. */
    private fun mixedThreadOf() = messages.associate { it.id to if (it.id in longMembers) longThread else 1000 + it.id }

    private fun assertOneMarked() = compose.onAllNodes(isSelected()).assertCountEquals(1)

    @Test
    fun anOlderMessageOfALongerConversationMovesAndMarksItsRow() {
        // #2336: J/K onto an older message of a conversation of three, off screen.
        threadOf = mixedThreadOf()
        showList(MessageListState(messages = messages, isLoading = false, grouped = true, threads = mixedThreads()))
        row(1).assertIsSelected()
        open(21)
        assertWholeInList("t$longThread")
        row(20).assertIsSelected()
        assertOneMarked()
        // J then K across single rows and the conversation: one mark at each step, on the open message's row.
        for (id in listOf(19L, 20L, 21L, 22L, 23L, 22L, 21L, 20L, 19L)) {
            open(id)
            val key: Any = if (id in longMembers) "t$longThread" else "t${1000 + id}"
            assertWholeInList(key)
            row(if (id in longMembers) 20L else id).assertIsSelected()
            assertOneMarked()
        }
    }

    @Test
    fun twoOpenMessagesMarkEachOnesConversation() {
        threadOf = mixedThreadOf()
        showList(MessageListState(messages = messages, isLoading = false, grouped = true, threads = mixedThreads()))
        compose.runOnIdle { openSet = setOf(22L, 25L) }
        compose.waitForIdle()
        // The first in the list is the conversation's row: the list scrolls to it, and both rows are marked.
        assertWholeInList("t$longThread")
        // Brought to the top, so the second one's row is on screen too.
        compose.runOnIdle {
            val index =
                listState.layoutInfo.visibleItemsInfo
                    .first { it.key == "t$longThread" }
                    .index
            runBlocking { listState.scrollToItem(index) }
        }
        compose.waitForIdle()
        row(20).assertIsSelected()
        row(25).assertIsSelected()
        compose.onAllNodes(isSelected()).assertCountEquals(2)
    }

    @Test
    fun aMessageOfTheConversationInAnotherFolderMarksNoRow() {
        // #2336 self-review: opened from search (or followed to another folder), not one this folder lists.
        threadOf = mixedThreadOf() + (999L to longThread)
        showList(MessageListState(messages = messages, isLoading = false, grouped = true, threads = mixedThreads()))
        open(12)
        val before = position()
        open(999)
        assertEquals(before, position())
        compose.onAllNodes(isSelected()).assertCountEquals(0)
    }

    @Test
    fun aConversationNotLoadedYetMarksNothingUntilItsRowArrives() {
        threadOf = mixedThreadOf()
        showList(
            MessageListState(messages = messages, isLoading = false, grouped = true, threads = mixedThreads(false)),
        )
        open(12)
        val before = position()
        open(21)
        assertEquals(before, position())
        compose.onAllNodes(isSelected()).assertCountEquals(0)
        // Its page loads: the row is found, marked and shown.
        compose.runOnIdle { listContent = listContent.copy(threads = mixedThreads()) }
        compose.waitForIdle()
        assertWholeInList("t$longThread")
        row(20).assertIsSelected()
        assertOneMarked()
    }

    @Test
    fun aRowUnderTheFirstVisibleHeaderScrolledPartlyOffIsShown() {
        // #2324 review: the date header is itself the first visible item, scrolled partly off and drawn pinned at
        // the top, over the top of row 1.
        showList()
        val header =
            compose.runOnIdle {
                listState.layoutInfo.visibleItemsInfo
                    .first { it.index == 0 }
                    .size
            }
        compose.runOnIdle { runBlocking { listState.scrollToItem(0, header / 2) } }
        compose.waitForIdle()
        assertEquals(0, position().first)
        open(2)
        open(1)
        assertWholeInList(1L)
    }

    @Test
    fun aFollowCutShortRunsAgainWhenTheRowIsBack() {
        // #2324 review: the open row leaves the list for a moment (a reload) while the list scrolls to it.
        showList()
        compose.mainClock.autoAdvance = false
        compose.runOnIdle { shown = 12 }
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeByFrame()
        compose.runOnIdle { listContent = MessageListState(messages = messages - message(12), isLoading = false) }
        compose.mainClock.advanceTimeByFrame()
        compose.runOnIdle { listContent = MessageListState(messages = messages, isLoading = false) }
        compose.mainClock.autoAdvance = true
        compose.waitForIdle()
        assertWholeInList(12L)
    }

    @Test
    fun aNewSearchStartsAtTheTopResults() {
        // #2324 review: J and K don't step through search results (#2307), so the open message doesn't move them.
        compose.setContent {
            MailcraneTheme {
                SearchContent(
                    state = SearchState(query = "subject", results = messages, resultsQuery = "subject"),
                    recent = emptyList(),
                    onQueryChange = {},
                    onSubmit = {},
                    onRecent = {},
                    onClearRecent = {},
                    onOpenMessage = {},
                    onBack = {},
                    openMessageIds = setOf(30L),
                )
            }
        }
        compose.waitForIdle()
        row(1).assertWhole()
    }

    @Test
    fun aConversationOpensAtItsOwnStartAndFollowsOnlyAChange() {
        // #2324 review: the message open as the conversation opens doesn't override where it starts (#1383).
        var open by mutableStateOf(setOf(30L))
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Plans",
                    messages = messages,
                    onBack = {},
                    revealedFolds = setOf(2L),
                    openMessageIds = open,
                )
            }
        }
        compose.waitForIdle()
        row(1).assertWhole()
        compose.runOnIdle { open = setOf(31L) }
        compose.waitForIdle()
        row(31).assertWhole()
    }

    @Test
    fun anOpenConversationFollows() {
        var open by mutableStateOf(setOf(1L))
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Plans",
                    messages = messages,
                    onBack = {},
                    // Every message as its own row, none folded away.
                    revealedFolds = setOf(2L),
                    openMessageIds = open,
                )
            }
        }
        for (id in 2L..16L) {
            compose.runOnIdle { open = setOf(id) }
            compose.waitForIdle()
        }
        row(16).assertWhole()
        row(16).assertIsSelected()
        compose.runOnIdle { open = setOf(1L) }
        compose.waitForIdle()
        row(1).assertWhole()
    }

    @Test
    fun aConversationComposedBeforeTheReaderOpensAMessageKeepsItsStart() {
        // #2324 self-review: nothing open yet as the conversation composes; the reader's first message isn't a step.
        var open by mutableStateOf(emptySet<Long>())
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Plans",
                    messages = messages,
                    onBack = {},
                    revealedFolds = setOf(2L),
                    openMessageIds = open,
                )
            }
        }
        compose.waitForIdle()
        compose.runOnIdle { open = setOf(30L) }
        compose.waitForIdle()
        row(1).assertWhole()
        compose.runOnIdle { open = setOf(31L) }
        compose.waitForIdle()
        row(31).assertWhole()
    }

    @Test
    fun aMessageInsideAFoldShowsTheFold() {
        // Messages 1 to 20 shown (their headers, as no body is given) fill the screen; 21 to 40 fold into one row.
        var open by mutableStateOf(setOf(1L))
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Plans",
                    messages = messages,
                    onBack = {},
                    expanded = (1L..20L).toSet(),
                    openMessageIds = open,
                )
            }
        }
        compose.onNodeWithTag(FOLD_ROW).assertDoesNotExist()
        compose.runOnIdle { open = setOf(30L) }
        compose.waitForIdle()
        compose.onNodeWithTag(FOLD_ROW).assertWhole()
    }

    @Test
    fun theListFollowsOnlyAMessageItHasntFollowedYet() {
        assertTrue(followsAgain(setOf(5L), LongArray(0)))
        assertTrue(followsAgain(setOf(6L), longArrayOf(5)))
        // The same set again: the list came back, or the row left the list and came back.
        assertFalse(followsAgain(setOf(5L), longArrayOf(5)))
        // The reader followed a move (#1025): the copy's id joins the one opened.
        assertFalse(followsAgain(setOf(9L, 5L), longArrayOf(5)))
        // One pane: nothing open beside the list.
        assertFalse(followsAgain(emptySet(), LongArray(0)))
    }

    @Test
    fun aRotationKeepsWhereTheUserScrolledTo() {
        val restoration = StateRestorationTester(compose)
        restoration.setContent {
            MailcraneTheme {
                listState = rememberLazyListState()
                val layout = mailLayoutFor(LocalConfiguration.current.screenWidthDp.dp)
                MessageListContent(
                    state = MessageListState(messages = messages, isLoading = false),
                    title = "Inbox",
                    snackbar = SnackbarHostState(),
                    onRefresh = {},
                    onLoadMore = {},
                    listState = listState,
                    openMessageIds = markedMessages(layout, shown, shown),
                )
            }
        }
        open(3)
        compose.runOnIdle { runBlocking { listState.scrollToItem(30) } }
        compose.waitForIdle()
        // The list is built again with the open message 3 far above: it stays where it was scrolled to.
        restoration.emulateSavedInstanceStateRestore()
        compose.waitForIdle()
        assertEquals(30, position().first)
    }

    // The decision alone, from the item positions. A 1000 px viewport, rows of 100 px; a pinned header of 40 px.

    private fun rows(
        first: Int,
        offset: Int,
        count: Int,
        size: Int = 100,
    ) = (0 until count).map { ListSlot(first + it, offset + it * size, size) }

    @Test
    fun aRowWhollyOnScreenStays() {
        val slots = rows(0, 0, 10)
        assertEquals(RowFollow.Stay, rowFollow(slots, 0, 0, 1000))
        assertEquals(RowFollow.Stay, rowFollow(slots, 5, 0, 1000))
        assertEquals(RowFollow.Stay, rowFollow(slots, 9, 0, 1000))
    }

    @Test
    fun aRowCutOffAtTheBottomScrollsUpJustEnough() {
        // Row 10 shows its top 50 px.
        val slots = rows(0, -50, 11)
        assertEquals(RowFollow.By(50), rowFollow(slots, 10, 0, 1000))
    }

    @Test
    fun aRowCutOffAtTheTopScrollsDownJustEnough() {
        val slots = rows(3, -30, 11)
        assertEquals(RowFollow.By(-30), rowFollow(slots, 3, 0, 1000))
    }

    @Test
    fun aRowUnderThePinnedHeaderCountsAsHidden() {
        // The header (item 0) pinned at the top over rows 3 and on; row 3 starts at 10, under the header's 40 px.
        val slots = listOf(ListSlot(0, 0, 40, header = true)) + rows(3, 10, 10)
        assertEquals(RowFollow.By(-30), rowFollow(slots, 3, 0, 1000))
        // Row 4 starts at 110, below the header: it stays.
        assertEquals(RowFollow.Stay, rowFollow(slots, 4, 0, 1000))
        // Pushed half off by the next header, the pinned one covers only its lower 20 px.
        val pushed = listOf(ListSlot(0, -20, 40, header = true)) + rows(3, 20, 10)
        assertEquals(RowFollow.Stay, rowFollow(pushed, 3, 0, 1000))
        val under = listOf(ListSlot(0, -20, 40, header = true)) + rows(3, 10, 10)
        assertEquals(RowFollow.By(-10), rowFollow(under, 3, 0, 1000))
    }

    @Test
    fun aPinnedHeaderThatIsTheFirstVisibleItemCountsToo() {
        // #2324 review: header 3 is the first visible item, scrolled 30 px off but drawn pinned at 0 over row 4.
        val slots = listOf(ListSlot(3, 0, 40, header = true)) + rows(4, 10, 10)
        assertEquals(RowFollow.By(-30), rowFollow(slots, 4, 0, 1000))
        // A header further down the list isn't pinned: the row above it and the one under it stay.
        val inline = rows(0, 0, 4) + ListSlot(4, 400, 40, header = true) + rows(5, 440, 5)
        assertEquals(RowFollow.Stay, rowFollow(inline, 5, 0, 1000))
    }

    @Test
    fun theEstimateForARowNotLaidOutIsCapped() {
        // #2324 review: only a 3000 px expanded message is on screen, its end at the bottom; the next row isn't laid
        // out. The estimate is an ordinary row's height, not the card's.
        val card = listOf(ListSlot(0, -2000, 3000))
        assertEquals(RowFollow.By(96), rowFollow(card, 1, 0, 1000, maxStep = 96))
        assertEquals(RowFollow.By(-2096), rowFollow(listOf(ListSlot(5, -2000, 3000)), 4, 0, 1000, maxStep = 96))
        // Ordinary rows under the cap keep their own height.
        assertEquals(RowFollow.By(100), rowFollow(rows(0, 0, 10), 10, 0, 1000, maxStep = 150))
    }

    @Test
    fun theNextRowNotLaidOutYetScrollsByARow() {
        // Rows 0 to 9 fill the viewport exactly; row 10 isn't laid out.
        val slots = rows(0, 0, 10)
        assertEquals(RowFollow.By(100), rowFollow(slots, 10, 0, 1000))
        assertEquals(RowFollow.By(300), rowFollow(slots, 12, 0, 1000))
        val lower = rows(20, 0, 10)
        assertEquals(RowFollow.By(-100), rowFollow(lower, 19, 0, 1000))
    }

    @Test
    fun aRowFarAwayIsJumpedTo() {
        val slots = rows(0, 0, 10)
        assertEquals(RowFollow.JumpTo(35), rowFollow(slots, 35, 0, 1000))
        val lower = rows(30, 0, 10)
        assertEquals(RowFollow.JumpTo(2), rowFollow(lower, 2, 0, 1000))
    }

    @Test
    fun aRowTallerThanTheListStaysWhileItsTopShows() {
        // At 200% font a row can be taller than the room left; and a conversation's message shown in full is.
        val tall = listOf(ListSlot(0, 0, 100), ListSlot(1, 100, 1500))
        assertEquals(RowFollow.Stay, rowFollow(tall, 1, 0, 1000))
        // #2324 review: only its top 5 px peek in at the bottom: not shown, it scrolls up to the top.
        val peeking = listOf(ListSlot(0, 0, 995), ListSlot(1, 995, 1500))
        assertEquals(RowFollow.By(995), rowFollow(peeking, 1, 0, 1000))
        // Half the room or more shows: it stays.
        assertEquals(RowFollow.Stay, rowFollow(listOf(ListSlot(0, 0, 500), ListSlot(1, 500, 1500)), 1, 0, 1000))
        val above = listOf(ListSlot(1, -200, 1500))
        assertEquals(RowFollow.By(-200), rowFollow(above, 1, 0, 1000))
    }

    @Test
    fun nothingLaidOutStays() {
        assertEquals(RowFollow.Stay, rowFollow(emptyList(), 3, 0, 1000))
    }

    @Test
    fun aViewportStartingBeforeZeroIsTheEdge() {
        // A list with padding before its content starts its viewport at a negative offset.
        val slots = rows(0, -16, 10)
        assertEquals(RowFollow.Stay, rowFollow(slots, 0, -16, 984))
    }
}
