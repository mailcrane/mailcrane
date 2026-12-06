package app.mailcrane.ui.messagelist

import android.app.Application
import android.view.ViewConfiguration
import androidx.activity.ComponentActivity
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeUp
import app.mailcrane.R
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.ui.message.DrawnIconKey
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.time.ZonedDateTime

/** Multi-select (M4-14) on the message list, against a state held here instead of a view model. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class SelectionUiTest {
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
            isSeen = id != 1L,
            isFlagged = false,
            hasAttachments = false,
        )

    private var state by mutableStateOf(
        MessageListState(messages = listOf(message(1), message(2), message(3)), isLoading = false),
    )

    // Drag to select (#554), as the view model does it.
    private var dragBase: Selected? = null
    private var dragAnchor: RowTarget? = null
    private var dragSelects = true

    private fun dragTo(target: RowTarget) {
        val base = dragBase ?: return
        val anchor = dragAnchor ?: return
        val next = rangeSelection(rowTargets(state), base, anchor, target, dragSelects)
        state = state.copy(selectedMessages = next.messages, selectedThreads = next.threads)
    }

    private val actions = mutableListOf<BulkAction>()
    private val opened = mutableListOf<Long>()

    private fun toggle(id: Long) {
        dragAnchor = RowTarget.Message(id)
        val selected = state.selectedMessages
        state = state.copy(selectedMessages = if (id in selected) selected - id else selected + id)
    }

    private fun show() {
        compose.setContent {
            MailcraneTheme {
                MessageListContent(
                    state = state,
                    title = "Inbox",
                    snackbar = SnackbarHostState(),
                    onRefresh = {},
                    onLoadMore = {},
                    onOpenMessage = { opened += it },
                    selection =
                        SelectionHandlers(
                            onToggleMessage = ::toggle,
                            onClear = { state = state.copy(selectedMessages = emptySet()) },
                            onAction = { actions += it },
                            onDragStart = { target ->
                                dragBase = Selected(state.selectedMessages, state.selectedThreads)
                                dragAnchor = target
                                dragSelects = (target as RowTarget.Message).id !in state.selectedMessages
                                dragTo(target)
                            },
                            onDragTo = ::dragTo,
                            onDragEnd = { dragBase = null },
                            onSelectTo = { target ->
                                dragBase = Selected(state.selectedMessages, state.selectedThreads)
                                dragSelects = true
                                dragTo(target)
                                dragBase = null
                                dragAnchor = target
                            },
                        ),
                )
            }
        }
    }

    private fun row(id: Long) = compose.onNodeWithContentDescription("From Sender $id", substring = true)

    /**
     * Presses [id] past the long-press timeout without lifting. The list's long-press is a timeout in the
     * drag detector, so the clock must move while the finger is down (one injected batch doesn't).
     */
    private fun pressAndHold(id: Long) {
        compose.onRoot().performTouchInput { down(centerOf(id)) }
        compose.mainClock.advanceTimeBy(ViewConfiguration.getLongPressTimeout() + 100L)
    }

    /** Where row [id] is now, in the root's coordinates. */
    private fun centerOf(id: Long) = row(id).fetchSemanticsNode().boundsInRoot.center

    /** A long-press on [id]: press, hold past the timeout, lift. */
    private fun longPress(id: Long) {
        pressAndHold(id)
        compose.onRoot().performTouchInput { up() }
        compose.waitForIdle()
    }

    @Test
    fun longPressStartsSelectionAndTheBarCounts() {
        show()
        compose.onAllNodesWithTag("selection-bar").assertCountEquals(0)
        longPress(2)
        compose.onNodeWithTag("selection-bar").assertExists()
        compose.onNodeWithText("1 selected").assertExists()
        // While selecting, a tap selects instead of opening.
        row(3).performClick()
        compose.onNodeWithText("2 selected").assertExists()
        assertEquals(emptyList<Long>(), opened)
        compose
            .onAllNodes(SemanticsMatcher.expectValue(SemanticsProperties.Selected, true))
            .assertCountEquals(2)
        row(3).performClick()
        compose.onNodeWithText("1 selected").assertExists()
    }

    @Test
    fun theBarOffersEveryActionAndClearEndsSelection() {
        show()
        longPress(2)
        // Message 2 is read, so the bar offers Mark as unread.
        compose.onNodeWithContentDescription("Mark as unread").performClick()
        compose.onNodeWithContentDescription("Archive").performClick()
        compose.onNodeWithContentDescription("Delete").performClick()
        // Flag, Move to… and Colour flags are in More (#1340).
        compose.onNodeWithContentDescription("More options").performClick()
        compose.onNodeWithText("Flag").performClick()
        assertEquals(listOf(BulkAction.UNREAD, BulkAction.ARCHIVE, BulkAction.DELETE, BulkAction.FLAG), actions)
        compose.onNodeWithContentDescription("More options").performClick()
        compose.onNodeWithText("Move to…").assertExists()
        compose.onNodeWithText("Colour flags…").assertExists()
        // Select all (a no-op here) closes the menu.
        compose.onNodeWithText("Select all").performClick()
        // With the unread message 1 selected too, it offers Mark as read.
        row(1).performClick()
        compose.onNodeWithContentDescription("Mark as read").assertExists()
        compose.onNodeWithContentDescription("Clear selection").performClick()
        compose.onAllNodesWithTag("selection-bar").assertCountEquals(0)
    }

    private fun draws(icon: Int) = SemanticsMatcher.expectValue(DrawnIconKey, icon)

    /** The Flag action by [label], in the bar (a described icon) or in More (a menu item's text). */
    private fun flagAction(label: String) = hasText(label) or hasContentDescription(label)

    /**
     * #1370: the bar's Flag and read actions draw what they offer, as the reader does: a filled star for "Remove
     * flag", an outline one for "Flag"; an open envelope for "Mark as read", a closed one for "Mark as unread".
     */
    @Test
    fun theBarsIconsShowWhatTheyOffer() {
        val flagged = listOf(message(1).copy(isFlagged = true), message(2).copy(isFlagged = true), message(3))
        // Message 1 is unread and flagged, message 2 read and flagged, message 3 read and not flagged.
        state = MessageListState(messages = flagged, isLoading = false, selectedMessages = setOf(1L, 2L))
        show()
        // Flag is in the bar here (#1757), or in More when the count needs the room; either draws the star.
        // SelectionBarTest checks the menu item's star on a narrow bar.
        compose.onNodeWithContentDescription("More options").performClick()
        compose.onNode(flagAction("Remove flag")).assert(draws(R.drawable.ic_mc_star_filled))
        compose.onNodeWithContentDescription("Mark as read").assert(draws(R.drawable.ic_mc_mail_open))

        state = state.copy(selectedMessages = setOf(2L))
        compose.onNode(flagAction("Remove flag")).assert(draws(R.drawable.ic_mc_star_filled))
        compose.onNodeWithContentDescription("Mark as unread").assert(draws(R.drawable.ic_mc_mail))

        // A mix of flagged and not: the outline star, "Flag".
        state = state.copy(selectedMessages = setOf(2L, 3L))
        compose.onNode(flagAction("Flag")).assert(draws(R.drawable.ic_mc_star))
        compose.onNode(flagAction("Remove flag")).assertDoesNotExist()
    }

    @Test
    fun backEndsSelectionFirst() {
        show()
        longPress(2)
        compose.runOnUiThread { compose.activity.onBackPressedDispatcher.onBackPressed() }
        compose.onAllNodesWithTag("selection-bar").assertCountEquals(0)
        assertEquals(emptySet<Long>(), state.selectedMessages)
    }

    /** #554: long-press a row and, without lifting, drag down: every row passed is selected; back up, fewer. */
    @Test
    fun aLongPressThenADragSelectsTheRowsPassed() {
        // Twelve rows, and the drag stays on rows 2 and 3, clear of the auto-scroll zones at the edges.
        state = state.copy(messages = (1L..12L).map(::message))
        show()
        pressAndHold(2)
        assertEquals(setOf(2L), state.selectedMessages)
        // Down over row 3, at its centre as laid out now (the top bar changes with selection).
        compose.onRoot().performTouchInput { moveTo(centerOf(3)) }
        compose.waitForIdle()
        assertEquals(setOf(2L, 3L), state.selectedMessages)
        // Back up to row 2, then lift: row 3 is given back.
        compose.onRoot().performTouchInput {
            moveTo(centerOf(2))
            up()
        }
        compose.waitForIdle()
        assertEquals(setOf(2L), state.selectedMessages)
        assertEquals(emptyList<Long>(), opened)
    }

    /** #554: an ordinary drag scrolls; it selects nothing. */
    @Test
    fun aDragWithoutALongPressSelectsNothing() {
        // Ids from 101, so "From Sender 101" matches one row only.
        state = state.copy(messages = (101L..130L).map(::message))
        show()
        row(101).assertExists()
        compose.onRoot().performTouchInput { swipeUp() }
        compose.waitForIdle()
        assertEquals(emptySet<Long>(), state.selectedMessages)
        // The list scrolled: the first row has gone off the top.
        row(101).assertDoesNotExist()
    }

    /** #554: TalkBack keeps "Select" as the long-press action, then offers "Select to here" while selecting. */
    @Test
    fun talkBackSelectsARangeWithoutDragging() {
        state = state.copy(messages = (1L..5L).map(::message))
        show()
        row(2).performSemanticsAction(SemanticsActions.OnLongClick)
        assertEquals(setOf(2L), state.selectedMessages)
        val selectToHere =
            row(4)
                .fetchSemanticsNode()
                .config[SemanticsActions.CustomActions]
                .first { it.label == "Select to here" }
        compose.runOnUiThread { selectToHere.action() }
        compose.waitForIdle()
        assertEquals(setOf(2L, 3L, 4L), state.selectedMessages)
    }

    @Test
    fun tapOpensWhenNotSelecting() {
        show()
        row(3).performClick()
        assertEquals(listOf(3L), opened)
    }

    @Test
    fun thePermanentDeleteDialogNamesTheCountAndConfirms() {
        var confirmed = false
        compose.setContent {
            MailcraneTheme { DeleteForGoodDialog(count = 2, onConfirm = { confirmed = true }, onDismiss = {}) }
        }
        compose.onNodeWithText("Delete 2 messages for good?").assertExists()
        compose.onNodeWithText("Delete for good").performClick()
        assertEquals(true, confirmed)
    }
}
