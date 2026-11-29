package app.mailcrane.ui.messagelist

import android.app.Application
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performScrollToIndex
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.core.ThreadSummary
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.time.LocalDate
import java.time.ZoneId
import java.time.ZonedDateTime
import java.util.Locale

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class DateHeadersUiTest {
    @get:Rule
    val compose = createComposeRule()

    // The list reads the real clock, so the rows are dated from it.
    private val now = ZonedDateTime.now()
    private val old =
        LocalDate
            .of(2020, 3, 15)
            .atStartOfDay(ZoneId.systemDefault())
            .plusHours(12)
            .toEpochSecond()

    private fun message(
        id: Long,
        date: Long,
    ) = MessageSummary(
        priority = Priority.NORMAL,
        id = id,
        fromName = "Sender $id",
        fromAddr = "sender$id@example.org",
        subject = "Subject $id",
        snippet = "",
        date = date,
        isSeen = true,
        isFlagged = false,
        hasAttachments = false,
    )

    private val messages =
        listOf(
            message(1, now.toEpochSecond()),
            message(2, now.minusDays(1).toEpochSecond()),
            message(3, old),
            message(4, old - 60),
        )

    private fun show(state: MessageListState) {
        compose.setContent {
            MailcraneTheme {
                MessageListContent(
                    state = state,
                    title = "Inbox",
                    snackbar = SnackbarHostState(),
                    onRefresh = {},
                    onLoadMore = {},
                )
            }
        }
    }

    private val isHeading = SemanticsMatcher.keyIsDefined(SemanticsProperties.Heading)

    @Test
    fun messageListHasOneHeadingPerGroup() {
        show(MessageListState(messages = messages, isLoading = false))
        compose.onNodeWithText("Today").assertExists()
        compose.onNodeWithText("Yesterday").assertExists()
        compose.onNodeWithText("March 2020").assertExists()
        compose.onAllNodesWithTag("date-header").assertCountEquals(3)
        compose.onAllNodes(isHeading).assertCountEquals(3)
    }

    @Test
    fun conversationListHasHeadingsToo() {
        val threads =
            listOf(
                ThreadSummary(10, "Plans", listOf("Ana", "Bob"), 3u, 0u, now.toEpochSecond(), false, false, 1),
                ThreadSummary(11, "Old", listOf("Cy"), 2u, 0u, old, false, false, 3),
            )
        show(MessageListState(messages = messages, isLoading = false, grouped = true, threads = threads))
        compose.onNodeWithText("Today").assertExists()
        compose.onNodeWithText("March 2020").assertExists()
        compose.onAllNodes(isHeading).assertCountEquals(2)
    }

    /** Shows [start] and returns a way to replace it, with the list's state for scrolling. */
    private fun showChanging(start: MessageListState): Pair<(MessageListState) -> Unit, LazyListState> {
        var state by mutableStateOf(start)
        lateinit var list: LazyListState
        compose.setContent {
            list = rememberLazyListState()
            MailcraneTheme {
                MessageListContent(
                    state = state,
                    title = "Inbox",
                    snackbar = SnackbarHostState(),
                    onRefresh = {},
                    onLoadMore = {},
                    listState = list,
                )
            }
        }
        compose.waitForIdle()
        return { next: MessageListState -> state = next } to list
    }

    /** The date header [label], not a row's date that reads the same ("Yesterday" on a conversation row). */
    private fun header(label: String) = hasText(label) and isHeading

    private fun headerY(label: String) =
        compose
            .onNode(header(label))
            .fetchSemanticsNode()
            .positionInRoot.y

    /**
     * [label]'s position before the change, every frame's after it (one at a time, for up to a second), and once
     * settled: a slide shows positions between the two ends; a snap shows none.
     */
    private fun movement(
        label: String,
        change: () -> Unit,
    ): Triple<Float, List<Float>, Float> {
        val before = headerY(label)
        compose.mainClock.autoAdvance = false
        change()
        val frames =
            (1..60).map {
                compose.mainClock.advanceTimeByFrame()
                headerY(label)
            }
        compose.mainClock.autoAdvance = true
        compose.waitForIdle()
        return Triple(before, frames, headerY(label))
    }

    private fun slid(
        before: Float,
        frames: List<Float>,
        after: Float,
    ) = frames.any { it < before - 0.5f && it > after + 0.5f }

    @Test
    fun aHeaderBelowADeletedRowSlidesUpRatherThanJumping() {
        // #1010: delete one of two Today rows; Yesterday's header moves up over several frames, as the rows do,
        // and ends where the list puts it. Before, rows slid and headers snapped.
        val twoToday = listOf(message(5, now.toEpochSecond())) + messages
        val (set, _) = showChanging(MessageListState(messages = twoToday, isLoading = false))
        val (before, frames, after) =
            movement("Yesterday") { set(MessageListState(messages = messages, isLoading = false)) }
        assertTrue("it moved up", after < before)
        assertTrue("part-way, not snapped: $before, $frames, $after", slid(before, frames, after))
    }

    @Test
    fun conversationHeadersSlideToo() {
        val thread = { id: Long, date: Long ->
            ThreadSummary(id, "T$id", listOf("Ana"), 2u, 0u, date, false, false, id)
        }
        val yesterday = now.minusDays(1).toEpochSecond()
        val three = listOf(thread(20, now.toEpochSecond()), thread(21, now.toEpochSecond()), thread(22, yesterday))
        val (set, _) =
            showChanging(MessageListState(messages = messages, isLoading = false, grouped = true, threads = three))
        val (before, frames, after) =
            movement("Yesterday") {
                set(MessageListState(messages = messages, isLoading = false, grouped = true, threads = three.drop(1)))
            }
        assertTrue("part-way, not snapped: $before, $frames, $after", slid(before, frames, after))
    }

    @Test
    fun switchingToConversationsReplacesHeadersRatherThanSlidingThem() {
        // #1036 review: the two lists' headers have their own keys, so a header isn't animated from its place in
        // the message list to its place in the conversation list.
        val thread = { id: Long, date: Long ->
            ThreadSummary(id, "T$id", listOf("Ana"), 2u, 0u, date, false, false, id)
        }
        val yesterday = now.minusDays(1).toEpochSecond()
        val threads = listOf(thread(30, yesterday))
        // One Today row above Yesterday, so its header is on screen (composed) in the message list.
        val (set, _) = showChanging(MessageListState(messages = messages, isLoading = false))
        val before = headerY("Yesterday")
        compose.mainClock.autoAdvance = false
        set(MessageListState(messages = messages, isLoading = false, grouped = true, threads = threads))
        // Every "Yesterday" header in each frame: for a frame the leaving one and the arriving one may both be
        // there, or neither (#1036 review).
        val frames =
            (1..60).flatMap {
                compose.mainClock.advanceTimeByFrame()
                compose
                    .onAllNodes(header("Yesterday"))
                    .fetchSemanticsNodes()
                    .map { it.positionInRoot.y }
            }
        compose.mainClock.autoAdvance = true
        compose.waitForIdle()
        val after = headerY("Yesterday")
        assertTrue("moved: $before, $after", kotlin.math.abs(before - after) > 0.5f)
        // A slide would pass through the positions between the two places; a replaced header never does.
        assertTrue("not slid: $before, $frames, $after", !slid(before, frames, after) && !slid(after, frames, before))
    }

    @Test
    fun aPinnedHeaderStaysPutWhenARowAboveLeaves() {
        // #1036 self-review: with Yesterday pinned at the top, a Today row leaving off-screen doesn't move it.
        val today = (1L..3L).map { message(100 + it, now.toEpochSecond()) }
        // From the middle of yesterday, so none falls on the day before, whenever the test runs.
        val noonYesterday =
            now
                .toLocalDate()
                .minusDays(1)
                .atTime(12, 0)
                .atZone(now.zone)
                .toEpochSecond()
        val older = (1L..40L).map { message(200 + it, noonYesterday - it) }
        val (set, list) = showChanging(MessageListState(messages = today + older, isLoading = false))
        compose.onNode(hasScrollToIndexAction()).performScrollToIndex(20)
        compose.waitForIdle()
        assertTrue("scrolled past Today", list.firstVisibleItemIndex > 5)
        val (before, frames, after) =
            movement("Yesterday") { set(MessageListState(messages = today.drop(1) + older, isLoading = false)) }
        val still = frames.all { kotlin.math.abs(it - before) < 0.5f }
        assertTrue("still pinned while it settles: $before, $frames", still)
        assertEquals("still pinned after", before, after, 0.5f)
    }

    @Test
    fun monthLabelsFollowTheLocale() {
        assertEquals("November", monthLabel(DateGroup.Month(2026, 11), 2026, Locale.UK))
        assertEquals("November 2025", monthLabel(DateGroup.Month(2025, 11), 2026, Locale.UK))
        assertEquals("2025年11月", monthLabel(DateGroup.Month(2025, 11), 2026, Locale.JAPAN))
        assertEquals("Oktober 2025", monthLabel(DateGroup.Month(2025, 10), 2026, Locale.GERMANY))
    }
}
