package app.mailcrane.ui.conversation

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.R
import app.mailcrane.core.ActionFailure
import app.mailcrane.core.BlockApplied
import app.mailcrane.core.BlockUndone
import app.mailcrane.core.BlockedEntry
import app.mailcrane.core.BlockedSenderKind
import app.mailcrane.core.BulkUndo
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.UNDO_WINDOW_MS
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.settings.SwipeAction
import app.mailcrane.ui.messagelist.BlockedUndo
import app.mailcrane.ui.messagelist.TestUndoClock
import app.mailcrane.ui.messagelist.UndoHandOff
import app.mailcrane.ui.messagelist.UndoOffer
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/** Criterion 3 of #571: deleting a conversation's last message closes it, and its Undo goes to the list. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class ConversationUndoHandOffTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun deletingTheLastMessageClosesAndHandsItsUndoToTheList() {
        val core =
            FakeThreadCore().apply {
                thread = listOf(threadMessage(1))
                deleteRemoves = true
            }
        val handOff = UndoHandOff()
        val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock(), handOff)
        var closed = false
        compose.setContent {
            MailcraneTheme {
                ConversationScreen(
                    threadId = THREAD,
                    title = "Lunch",
                    onBack = { closed = true },
                    onOpenMessage = {},
                    viewModel = vm,
                    expandedBody = {},
                )
            }
        }
        compose.waitForIdle()
        compose.runOnIdle { vm.swipe(threadMessage(1), SwipeAction.DELETE) }
        compose.waitForIdle()
        assertTrue("the empty conversation closed", closed)
        assertEquals("its Undo went to the list", UndoOffer(1, SwipeAction.DELETE, 0), handOff.pending.value?.offer)
        assertNull("and isn't left for the next opening", vm.undo.value.offer)
    }

    /**
     * #1369: a message opened from the conversation and archived in the reader offers its Undo back here when the
     * conversation shows again, and Undo runs once.
     */
    @Test
    fun theReadersUndoShowsOnTheConversationAndUndoesOnce() {
        val core = FakeThreadCore().apply { thread = listOf(threadMessage(1), threadMessage(42)) }
        val handOff = UndoHandOff()
        val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock(), handOff)
        compose.setContent {
            MailcraneTheme {
                ConversationScreen(
                    threadId = THREAD,
                    title = "Lunch",
                    onBack = {},
                    onOpenMessage = {},
                    viewModel = vm,
                    expandedBody = {},
                )
            }
        }
        compose.waitForIdle()
        // Archived in the reader: the conversation reads again without it, and still knows it was its message.
        core.thread = listOf(threadMessage(1))
        compose.runOnIdle { core.events.tryEmit(CoreEvent.MessagesChanged(INBOX)) }
        compose.waitForIdle()
        compose.runOnIdle { handOff.handToList(UndoOffer(42, SwipeAction.ARCHIVE, 0), ACCOUNT) }
        compose.waitForIdle()
        val app = RuntimeEnvironment.getApplication()
        compose.onNodeWithText(app.getString(R.string.swipe_archived)).assertIsDisplayed()
        assertNull("taken here, so the list won't show it again", handOff.pending.value)
        compose.onNodeWithText(app.getString(R.string.undo_send_undo)).performClick()
        compose.waitForIdle()
        assertEquals(listOf(42L), core.undoAsked)
    }

    /** #3025: a sender blocked in the reader: Undo here unblocks too, instead of only moving the message back. */
    @Test
    fun theReadersBlockIsUndoneWhole() {
        val undone = mutableListOf<BlockApplied>()
        val fake = FakeThreadCore().apply { thread = listOf(threadMessage(1), threadMessage(42)) }
        val core =
            object : MailboxCore by fake {
                override suspend fun undoBlock(applied: BlockApplied): BlockUndone {
                    undone += applied
                    return BlockUndone(BulkUndo(1u, 0u))
                }
            }
        val handOff = UndoHandOff()
        val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock(), handOff)
        compose.setContent {
            MailcraneTheme {
                ConversationScreen(
                    threadId = THREAD,
                    title = "Lunch",
                    onBack = {},
                    onOpenMessage = {},
                    viewModel = vm,
                    expandedBody = {},
                )
            }
        }
        compose.waitForIdle()
        val kind = BlockedSenderKind.ADDRESS
        val applied =
            BlockApplied(listOf(ACCOUNT), listOf(42), listOf(BlockedEntry(ACCOUNT, kind, "ann@example.org")), 0u)
        val blocked = BlockedUndo(applied, 1, kind, "ann@example.org")
        compose.runOnIdle { handOff.handToList(UndoOffer(42, SwipeAction.DELETE, 0, blocked), ACCOUNT) }
        compose.waitForIdle()
        val app = RuntimeEnvironment.getApplication()
        compose.onNodeWithText("Blocked", substring = true).assertIsDisplayed()
        compose.onNodeWithText(app.getString(R.string.undo_send_undo)).performClick()
        compose.waitForIdle()
        assertEquals(listOf(applied), undone)
        assertTrue("not the plain undo", fake.undoAsked.isEmpty())
    }

    /**
     * #1369 review: an offer for a message that isn't in this conversation (another conversation's, handed to the
     * list when it closed) and a late notice stay for the list.
     */
    @Test
    fun anotherConversationsUndoAndNoticeAreLeftForTheList() {
        val handOff = UndoHandOff()
        val vm = ConversationViewModel(FakeThreadCore(), FakeAppSettings(), THREAD, TestUndoClock(), handOff)
        compose.setContent {
            MailcraneTheme {
                ConversationScreen(
                    threadId = THREAD,
                    title = "Lunch",
                    onBack = {},
                    onOpenMessage = {},
                    viewModel = vm,
                    expandedBody = {},
                )
            }
        }
        compose.waitForIdle()
        compose.runOnIdle {
            handOff.handToList(UndoOffer(42, SwipeAction.ARCHIVE, 0), ACCOUNT)
            handOff.notice(R.string.action_not_applied, ACCOUNT, 0)
        }
        compose.waitForIdle()
        assertNotNull(handOff.pending.value)
        assertNotNull(handOff.notice.value)
        assertNull(vm.undo.value.offer)
    }

    /** #572 review: leaving by Back while an Undo is on offer hands it to the list too. */
    @Test
    fun leavingByBackHandsTheUndoToTheList() {
        val core = FakeThreadCore().apply { deleteRemoves = true }
        val handOff = UndoHandOff()
        val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock(), handOff)
        var shown by mutableStateOf(true)
        compose.setContent {
            MailcraneTheme {
                if (shown) {
                    ConversationScreen(
                        threadId = THREAD,
                        title = "Lunch",
                        onBack = {},
                        onOpenMessage = {},
                        viewModel = vm,
                        expandedBody = {},
                    )
                }
            }
        }
        compose.waitForIdle()
        compose.runOnIdle { vm.swipe(threadMessage(1), SwipeAction.DELETE) }
        compose.waitForIdle()
        assertNull("still open (message 2 is left), so not handed yet", handOff.pending.value?.offer)
        shown = false
        compose.waitForIdle()
        assertEquals(UndoOffer(1, SwipeAction.DELETE, 0), handOff.pending.value?.offer)
        assertNull("not left for the next opening", vm.undo.value.offer)
    }

    /** #800: a message opened over the conversation keeps its Undo there, for the time left, not handed off. */
    @Test
    fun aMessageOpenedOverTheConversationKeepsItsUndo() {
        val core = FakeThreadCore().apply { deleteRemoves = true }
        val clock = TestUndoClock()
        val handOff = UndoHandOff()
        val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, clock, handOff)
        var shown by mutableStateOf(true)
        compose.setContent {
            MailcraneTheme {
                if (shown) {
                    ConversationScreen(
                        threadId = THREAD,
                        title = "Lunch",
                        onBack = {},
                        onOpenMessage = {},
                        // A message covers it: the conversation is still open.
                        closing = { false },
                        viewModel = vm,
                        expandedBody = {},
                    )
                }
            }
        }
        compose.waitForIdle()
        compose.runOnIdle { vm.swipe(threadMessage(1), SwipeAction.DELETE) }
        compose.waitForIdle()
        clock.now = 1_000
        shown = false
        compose.waitForIdle()
        assertNull("not handed to the list", handOff.pending.value?.offer)
        val offer = vm.undo.value.offer
        assertEquals("kept for the return", UndoOffer(1, SwipeAction.DELETE, 0), offer)
        clock.now = 3_000
        assertEquals("shown again for what is left", UNDO_WINDOW_MS - 3_000, vm.undoTimeLeft(checkNotNull(offer)))
        shown = true
        compose.waitForIdle()
        assertNull("still not handed", handOff.pending.value?.offer)
        compose.onNodeWithText("Undo").assertIsDisplayed()
    }

    /** #815: Back while the swipe is still in flight: its Undo reaches the list when it completes, not the conversation. */
    @Test
    fun aSwipeStillInFlightWhenTheConversationClosesHandsItsUndoOver() {
        val gate = CompletableDeferred<Unit>()
        val core = FakeThreadCore().apply { swipeGate = gate }
        val handOff = UndoHandOff()
        val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock(), handOff)
        var shown by mutableStateOf(true)
        compose.setContent {
            MailcraneTheme {
                if (shown) {
                    ConversationScreen(
                        threadId = THREAD,
                        title = "Lunch",
                        onBack = {},
                        onOpenMessage = {},
                        viewModel = vm,
                        expandedBody = {},
                    )
                }
            }
        }
        compose.waitForIdle()
        compose.runOnIdle { vm.swipe(threadMessage(1), SwipeAction.DELETE) }
        shown = false
        compose.waitForIdle()
        assertNull("nothing yet: the call hasn't returned", handOff.pending.value?.offer)
        compose.runOnIdle { gate.complete(Unit) }
        compose.waitForIdle()
        assertEquals(UndoOffer(1, SwipeAction.DELETE, 0), handOff.pending.value?.offer)
        assertNull("not left for the next opening", vm.undo.value.offer)
    }

    /** #815: a swipe completing after its window, or refused, after the close: no Undo; a refusal is said. */
    @Test
    fun aLateOrRefusedSwipeAfterTheCloseOffersNoUndoAndARefusalIsSaid() {
        val gate = CompletableDeferred<Unit>()
        val core = FakeThreadCore().apply { swipeGate = gate }
        val clock = TestUndoClock()
        val handOff = UndoHandOff()
        val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, clock, handOff)
        vm.close()
        vm.swipe(threadMessage(1), SwipeAction.DELETE)
        clock.now = UNDO_WINDOW_MS
        gate.complete(Unit)
        compose.waitForIdle()
        assertNull("past its window", handOff.pending.value?.offer)
        // A refusal after the close is said through the list (the conversation's notices are gone with it).
        core.swipeGate = null
        core.actionFailure = ActionFailure.NoArchiveFolder()
        vm.swipe(threadMessage(2), SwipeAction.DELETE)
        compose.waitForIdle()
        val notice = handOff.notice.value
        assertNotNull("the refusal reaches the list", notice)
        assertNull(handOff.pending.value?.offer)
    }
}
