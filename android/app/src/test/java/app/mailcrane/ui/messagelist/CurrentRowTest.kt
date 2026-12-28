package app.mailcrane.ui.messagelist

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.core.ThreadSummary
import app.mailcrane.ui.MailLayout
import app.mailcrane.ui.conversation.ConversationContent
import app.mailcrane.ui.folders.markedMessages
import app.mailcrane.ui.folders.rememberMarkedMessages
import app.mailcrane.ui.mailLayoutFor
import app.mailcrane.ui.search.SearchContent
import app.mailcrane.ui.search.SearchState
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.time.ZonedDateTime
import java.util.Locale
import kotlin.math.abs

/**
 * #1450: with the list and the reader side by side, the open message's row is marked: a tint, a bar on its
 * start edge, and "selected" for TalkBack. In one pane nothing is marked.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB-w900dp-h600dp")
class CurrentRowTest {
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

    private val messages = listOf(message(1), message(2), message(3))

    private fun thread(
        id: Long,
        count: UInt,
        newest: Long,
    ) = ThreadSummary(
        threadId = id,
        subject = "Thread $id",
        participants = listOf("Sender $newest"),
        messageCount = count,
        unreadCount = 0u,
        lastDate = now - newest,
        hasAttachments = false,
        isFlagged = false,
        newestMessageId = newest,
    )

    private var state by mutableStateOf(MessageListState(messages = messages, isLoading = false))

    /** The message the reader shows, as MailboxScreen holds it. */
    private var shown by mutableStateOf<Long?>(2)

    /** The message asked for, when the reader shows another (the copy after a followed move, #1025). */
    private var asked by mutableStateOf<Long?>(null)

    /** The list as MailboxScreen shows it beside the reader: the layout from the screen's width. */
    private fun showList() {
        compose.setContent {
            MailcraneTheme {
                val layout = mailLayoutFor(LocalConfiguration.current.screenWidthDp.dp)
                MessageListContent(
                    state = state,
                    title = "Inbox",
                    snackbar = SnackbarHostState(),
                    onRefresh = {},
                    onLoadMore = {},
                    onOpenMessage = {},
                    openMessageIds = markedMessages(layout, shown, asked ?: shown),
                )
            }
        }
    }

    private fun row(id: Long) = compose.onNodeWithContentDescription("From Sender $id", substring = true)

    private fun thread(id: Long) = compose.onNodeWithContentDescription("Thread $id", substring = true)

    /**
     * Not marked, and nothing for TalkBack to say about it: outside selection a row that isn't open carries no
     * "selected" state at all, so TalkBack doesn't read "not selected" on every row (#1450 self-review).
     */
    private fun SemanticsNodeInteraction.assertNotMarked() = assert(notMarked)

    private val notMarked = SemanticsMatcher.keyNotDefined(SemanticsProperties.Selected)

    @Test
    fun theOpenMessagesRowIsMarkedAndTheMarkFollowsTheReader() {
        showList()
        row(2).assertIsSelected()
        row(1).assertNotMarked()
        row(3).assertNotMarked()
        // J or K, or a message that followed a move (#1025): the reader shows another one.
        shown = 3
        compose.waitForIdle()
        row(3).assertIsSelected()
        row(2).assertNotMarked()
    }

    @Test
    fun theRowOpenedStaysMarkedWhenTheReaderShowsItsMovedCopy() {
        // The reader followed a move (#1025): it shows the copy, 99, while the list still holds the row opened.
        asked = 2
        shown = 99
        showList()
        row(2).assertIsSelected()
        row(1).assertNotMarked()
    }

    @Test
    @Config(qualifiers = "w360dp-h800dp")
    fun inOnePaneNothingIsMarked() {
        showList()
        for (id in 1L..3L) row(id).assertNotMarked()
    }

    @Test
    fun aConversationRowIsMarkedWhenItsNewestMessageIsOpenWhateverItsLength() {
        // #2336: the row is marked whichever of its messages is open, so a longer conversation is marked too (before,
        // only a thread of one was). Thread 20's one message isn't loaded, so it shows as a conversation row.
        state =
            state.copy(
                grouped = true,
                threads = listOf(thread(10, 3u, 2), thread(20, 1u, 7)),
            )
        shown = 2
        showList()
        thread(10).assertIsSelected()
        thread(20).assertNotMarked()
        shown = 7
        compose.waitForIdle()
        thread(20).assertIsSelected()
        thread(10).assertNotMarked()
    }

    @Test
    fun whileSelectingTalkBackHearsTheMultiSelectStateAndTheTintIsTheSelections() {
        state = state.copy(selectedMessages = setOf(1))
        shown = 2
        showList()
        // Selecting: "selected" means picked, so the open but unpicked row isn't.
        row(1).assertIsSelected()
        row(2).assertIsNotSelected()
    }

    @Test
    fun theConversationMarksTheOpenMessage() {
        compose.setContent {
            MailcraneTheme {
                ConversationContent(
                    title = "Plans",
                    messages = messages,
                    onBack = {},
                    openMessageIds = setOf(3),
                )
            }
        }
        row(3).assertIsSelected()
        row(1).assertNotMarked()
    }

    @Test
    fun searchMarksTheOpenResult() {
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
                    openMessageIds = setOf(1),
                )
            }
        }
        row(1).assertIsSelected()
        row(2).assertNotMarked()
    }

    @Test
    fun theLayoutDecidesWhetherAnythingIsMarked() {
        assertTrue(markedMessages(MailLayout.ONE_PANE, 5, 4).isEmpty())
        // The copy the reader shows once it followed a move (#1025), and the one asked for.
        assertEquals(setOf(5L, 4L), markedMessages(MailLayout.TWO_PANES, 5, 4))
        assertEquals(setOf(4L), markedMessages(MailLayout.THREE_PANES, null, 4))
        assertTrue(markedMessages(MailLayout.TWO_PANES, null, null).isEmpty())
    }

    @Test
    fun theMarkedSetStaysTheSameAcrossRecompositions() {
        // #1768 review: a new set on each recomposition of the mailbox redraws every row of the list.
        var tick by mutableStateOf(0)
        var shown by mutableStateOf(5L)
        val sets = mutableListOf<Set<Long>>()
        compose.setContent {
            // Read here, so a new tick recomposes this content as any other change to the mailbox does.
            if (tick >= 0) sets += rememberMarkedMessages(MailLayout.TWO_PANES, shown, 4)
        }
        compose.runOnIdle { tick = 1 }
        compose.waitForIdle()
        assertEquals(2, sets.size)
        assertSame(sets[0], sets[1])
        // But a new message shown is a new set: the old row must not stay marked.
        compose.runOnIdle { shown = 7L }
        compose.waitForIdle()
        assertEquals(setOf(7L, 4L), sets.last())
    }

    @Test
    fun aThreadMarksAsOneMessageTheWayTheRestOfTheListCountsIt() {
        // #1768 review: `<= 1u`, as everywhere else that asks whether a thread is a single message.
        val one = ThreadSummary(4, "Hi", listOf("Ana"), 1u, 1u, 1_000, false, false, 4)
        assertTrue(isCurrentThread(one, setOf(4L)))
        assertTrue(isCurrentThread(one.copy(messageCount = 0u), setOf(4L)))
        // #2336: a longer conversation is marked too, by its newest message or by the thread an older one is in.
        assertTrue(isCurrentThread(one.copy(messageCount = 2u), setOf(4L)))
        assertTrue(isCurrentThread(one.copy(messageCount = 3u), setOf(2L), setOf(4L)))
        assertFalse(isCurrentThread(one.copy(messageCount = 3u), setOf(2L), setOf(9L)))
        assertFalse(isCurrentThread(one, setOf(5L)))
    }

    /**
     * The colour [x] dp in from the left edge of [node] (from the right edge when negative), halfway down. The
     * bar is 4 dp wide and the row's content starts 8 dp in, so 2 dp is on the bar and 6 dp on the background.
     */
    private fun colourAt(
        node: SemanticsNodeInteraction,
        x: Int,
    ): Color {
        val pixels = node.captureToImage().toPixelMap()
        val px = with(compose.density) { abs(x).dp.roundToPx() }
        return pixels[if (x < 0) pixels.width - px else px, pixels.height / 2]
    }

    private fun showRow(
        current: Boolean,
        selected: Boolean = false,
        selecting: Boolean = selected,
        direction: LayoutDirection = LayoutDirection.Ltr,
        colours: (primary: Color, tint: Color, picked: Color) -> Unit = { _, _, _ -> },
    ) {
        compose.setContent {
            MailcraneTheme {
                CompositionLocalProvider(LocalLayoutDirection provides direction) {
                    val scheme = MaterialTheme.colorScheme
                    colours(scheme.primary, scheme.surfaceContainerHighest, scheme.secondaryContainer)
                    MessageRow(
                        message = message(1),
                        now = ZonedDateTime.now(),
                        locale = Locale.UK,
                        selecting = selecting,
                        selected = selected,
                        current = current,
                    )
                }
            }
        }
    }

    @Test
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun theBarIsOnTheStartEdgeAndNotOnlyColour() {
        var primary = Color.Unspecified
        showRow(current = true, colours = { p, _, _ -> primary = p })
        assertEquals("bar at the start", primary, colourAt(row(1), 2))
        assertNotEquals("bar only 4 dp wide", primary, colourAt(row(1), 6))
    }

    @Test
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun inRightToLeftTheBarIsOnTheRight() {
        var primary = Color.Unspecified
        showRow(current = true, direction = LayoutDirection.Rtl, colours = { p, _, _ -> primary = p })
        assertEquals("bar at the start, on the right", primary, colourAt(row(1), -2))
        assertNotEquals(primary, colourAt(row(1), 2))
    }

    @Test
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun aRowThatIsntOpenHasNoBarAndNoTint() {
        var primary = Color.Unspecified
        var tint = Color.Unspecified
        showRow(current = false, colours = { p, t, _ ->
            primary = p
            tint = t
        })
        assertNotEquals(primary, colourAt(row(1), 2))
        assertNotEquals(tint, colourAt(row(1), 6))
    }

    @Test
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun theOpenRowIsTinted() {
        var tint = Color.Unspecified
        showRow(current = true, colours = { _, t, _ -> tint = t })
        assertEquals(tint, colourAt(row(1), -2))
    }

    @Test
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun aPickedOpenRowHasTheSelectionTintAndTheBar() {
        var primary = Color.Unspecified
        var picked = Color.Unspecified
        showRow(current = true, selected = true, colours = { p, _, s ->
            primary = p
            picked = s
        })
        row(1).assertIsSelected()
        assertEquals(primary, colourAt(row(1), 2))
        assertEquals(picked, colourAt(row(1), -2))
    }

    @Test
    @GraphicsMode(GraphicsMode.Mode.NATIVE)
    fun whileSelectingAnOpenRowNotPickedHasNoTintSoItDoesntLookPicked() {
        var tint = Color.Unspecified
        var picked = Color.Unspecified
        showRow(current = true, selecting = true, colours = { _, t, s ->
            tint = t
            picked = s
        })
        row(1).assertIsNotSelected()
        val background = colourAt(row(1), -2)
        assertNotEquals(tint, background)
        assertNotEquals(picked, background)
    }
}
