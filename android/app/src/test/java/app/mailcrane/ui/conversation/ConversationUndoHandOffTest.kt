package app.mailcrane.ui.conversation

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import app.mailcrane.core.UNDO_WINDOW_MS
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.settings.SwipeAction
import app.mailcrane.ui.messagelist.TestUndoClock
import app.mailcrane.ui.messagelist.UndoOffer
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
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
        val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
        var closed = false
        var handed: UndoOffer? = null
        compose.setContent {
            MailcraneTheme {
                ConversationScreen(
                    threadId = THREAD,
                    title = "Lunch",
                    onBack = { closed = true },
                    onOpenMessage = {},
                    onUndoHandOff = { handed = it },
                    viewModel = vm,
                )
            }
        }
        compose.waitForIdle()
        compose.runOnIdle { vm.swipe(threadMessage(1), SwipeAction.DELETE) }
        compose.waitForIdle()
        assertTrue("the empty conversation closed", closed)
        assertEquals("its Undo went to the list", UndoOffer(1, SwipeAction.DELETE, 0), handed)
        assertNull("and isn't left for the next opening", vm.undo.value.offer)
    }

    /** #572 review: leaving by Back while an Undo is on offer hands it to the list too. */
    @Test
    fun leavingByBackHandsTheUndoToTheList() {
        val core = FakeThreadCore().apply { deleteRemoves = true }
        val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
        var shown by mutableStateOf(true)
        var handed: UndoOffer? = null
        compose.setContent {
            MailcraneTheme {
                if (shown) {
                    ConversationScreen(
                        threadId = THREAD,
                        title = "Lunch",
                        onBack = {},
                        onOpenMessage = {},
                        onUndoHandOff = { handed = it },
                        viewModel = vm,
                    )
                }
            }
        }
        compose.waitForIdle()
        compose.runOnIdle { vm.swipe(threadMessage(1), SwipeAction.DELETE) }
        compose.waitForIdle()
        assertNull("still open (message 2 is left), so not handed yet", handed)
        shown = false
        compose.waitForIdle()
        assertEquals(UndoOffer(1, SwipeAction.DELETE, 0), handed)
        assertNull("not left for the next opening", vm.undo.value.offer)
    }

    /** #800: a message opened over the conversation keeps its Undo there, for the time left, not handed off. */
    @Test
    fun aMessageOpenedOverTheConversationKeepsItsUndo() {
        val core = FakeThreadCore().apply { deleteRemoves = true }
        val clock = TestUndoClock()
        val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, clock)
        var shown by mutableStateOf(true)
        var handed: UndoOffer? = null
        compose.setContent {
            MailcraneTheme {
                if (shown) {
                    ConversationScreen(
                        threadId = THREAD,
                        title = "Lunch",
                        onBack = {},
                        onOpenMessage = {},
                        onUndoHandOff = { handed = it },
                        // A message covers it: the conversation is still open.
                        closing = { false },
                        viewModel = vm,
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
        assertNull("not handed to the list", handed)
        val offer = vm.undo.value.offer
        assertEquals("kept for the return", UndoOffer(1, SwipeAction.DELETE, 0), offer)
        clock.now = 3_000
        assertEquals("shown again for what is left", UNDO_WINDOW_MS - 3_000, vm.undoTimeLeft(checkNotNull(offer)))
        shown = true
        compose.waitForIdle()
        assertNull("still not handed", handed)
        compose.onNodeWithText("Undo").assertIsDisplayed()
    }
}
