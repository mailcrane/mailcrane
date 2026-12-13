package app.mailcrane.ui.conversation

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.ui.messagelist.TestUndoClock
import app.mailcrane.ui.messagelist.UndoHandOff
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #2150: a conversation held only in Trash, opened from its Trash row, stays open with the three messages the row
 * counted. Before, the read left Trash out, came back empty, and the screen closed at once ("closes: empty after
 * its swipes").
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class ConversationTrashOriginTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    @Test
    fun aTrashConversationOpenedFromTrashStaysOpen() {
        val inTrash = (1L..3L).map { threadMessage(it, TRASH) }
        val core =
            FakeThreadCore().apply {
                thread = emptyList()
                inFolder = mapOf(TRASH to inTrash)
            }
        val vm =
            ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock(), UndoHandOff(), TRASH)
        var closed = false
        compose.activityRule.scenario.onActivity { activity ->
            activity.setContent {
                MailcraneTheme {
                    ConversationScreen(
                        threadId = THREAD,
                        title = "Lunch",
                        onBack = { closed = true },
                        originFolderId = TRASH,
                        onOpenMessage = {},
                        viewModel = vm,
                        expandedBody = {},
                    )
                }
            }
        }
        compose.waitForIdle()
        assertFalse("the conversation stays open", closed)
        assertEquals("the three messages the row counted", 3, vm.messages.value?.size)
    }
}
