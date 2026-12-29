package app.mailcrane.ui.conversation

import android.app.Activity
import android.app.Application
import android.view.ViewGroup
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.R
import app.mailcrane.core.UNDO_WINDOW_MS
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.settings.SwipeAction
import app.mailcrane.ui.messagelist.TestUndoClock
import app.mailcrane.ui.messagelist.UndoHandOff
import app.mailcrane.ui.messagelist.UndoOffer
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

/**
 * #2986: a Delete on a conversation's card, then a rotation. The Undo is on the new screen for what is left of its
 * window, in the other layout too (one pane in portrait, the conversation in the narrow left pane in landscape, each
 * from its own call site as in `MailboxScreen`), and Undo there brings the message back, once.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class ConversationUndoRotationTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val core = FakeThreadCore().apply { deleteRemoves = true }
    private val clock = TestUndoClock()
    private val handOff = UndoHandOff()
    private val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, clock, handOff)

    /** Landscape: the conversation in the list pane beside the reading pane, from another call site. */
    private var twoPanes by mutableStateOf(false)

    private val deleted = RuntimeEnvironment.getApplication().getString(R.string.swipe_deleted)
    private val undo = RuntimeEnvironment.getApplication().getString(R.string.undo_send_undo)

    @Composable
    private fun Conversation() {
        // `closing` as MailboxScreen passes it with no message open over the conversation: any leave but a
        // rotation is a close.
        ConversationScreen(
            threadId = THREAD,
            title = "Lunch",
            onBack = {},
            onOpenMessage = {},
            viewModel = vm,
            expandedBody = {},
        )
    }

    private fun show(activity: ComponentActivity) {
        activity.setContent {
            MailcraneTheme {
                if (twoPanes) {
                    Row(Modifier.fillMaxSize()) {
                        Box(Modifier.weight(0.42f).fillMaxHeight()) { Conversation() }
                        Box(Modifier.weight(0.58f).fillMaxHeight())
                    }
                } else {
                    Conversation()
                }
            }
        }
    }

    private fun setChangingConfigurations(
        activity: Activity,
        changing: Boolean,
    ) {
        Activity::class.java.getDeclaredField("mChangingConfigurations").run {
            isAccessible = true
            setBoolean(activity, changing)
        }
    }

    /** Tears the screen down as a rotation does, then shows it again in the other layout, on the same view model. */
    private fun rotate() {
        compose.activityRule.scenario.onActivity { activity ->
            setChangingConfigurations(activity, true)
            activity.findViewById<ViewGroup>(android.R.id.content).removeAllViews()
        }
        compose.waitForIdle()
        twoPanes = !twoPanes
        compose.activityRule.scenario.onActivity { activity ->
            setChangingConfigurations(activity, false)
            show(activity)
        }
        compose.waitForIdle()
    }

    /** Opens the conversation and deletes message 1 from its card, as of [clock] 0. */
    private fun deleteFromTheCard() {
        compose.activityRule.scenario.onActivity(::show)
        compose.waitForIdle()
        compose.runOnIdle { vm.deleteInline(threadMessage(1)) }
        compose.waitForIdle()
        compose.onNodeWithText(deleted).assertIsDisplayed()
        compose.onNodeWithText(undo).assertIsDisplayed()
    }

    @Test
    fun theUndoIsShownAgainAfterARotationAndUndoesTheDelete() {
        deleteFromTheCard()
        clock.now = 2_000
        rotate()
        compose.onNodeWithText(deleted).assertIsDisplayed()
        compose.onNodeWithText(undo).assertIsDisplayed()
        val offer = vm.undo.value.offer
        assertEquals("the same offer, not a new one", UndoOffer(1, SwipeAction.DELETE, 0), offer)
        assertEquals("for the time left", UNDO_WINDOW_MS - 2_000, vm.undoTimeLeft(checkNotNull(offer)))
        assertNull("a rotation is no close: nothing handed to the list", handOff.pending.value)
        compose.onNodeWithText(undo).performClick()
        compose.waitForIdle()
        assertEquals(listOf(1L), core.undoAsked)
    }

    @Test
    fun rotatingBackShowsItAgainToo() {
        deleteFromTheCard()
        clock.now = 1_000
        rotate()
        compose.onNodeWithText(undo).assertIsDisplayed()
        clock.now = 2_000
        rotate()
        compose.onNodeWithText(deleted).assertIsDisplayed()
        compose.onNodeWithText(undo).performClick()
        compose.waitForIdle()
        assertEquals(listOf(1L), core.undoAsked)
    }

    @Test
    fun aRotationAfterTheWindowShowsNothing() {
        deleteFromTheCard()
        clock.now = UNDO_WINDOW_MS
        rotate()
        compose.onNodeWithText(undo).assertDoesNotExist()
        assertNull("handled, past its window", vm.undo.value.offer)
        assertEquals("the message stays deleted", emptyList<Long>(), core.undoAsked)
    }

    /** #1135 stays true: an Undo tapped in the rotation's frame undoes once, and isn't offered again after it. */
    @Test
    fun anUndoTappedInTheRotationsFrameUndoesOnce() {
        deleteFromTheCard()
        compose.onNodeWithText(undo).performClick()
        rotate()
        assertEquals(listOf(1L), core.undoAsked)
        compose.onNodeWithText(undo).assertDoesNotExist()
    }
}
