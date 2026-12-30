package app.mailcrane.ui.conversation

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import app.mailcrane.core.AttachmentInfo
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.ui.message.SaveTarget
import app.mailcrane.ui.messagelist.TestUndoClock
import app.mailcrane.ui.messagelist.UndoHandOff
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * A save-as result finds its card in the conversation's screen: one collapsed and off screen after a process death is
 * opened and scrolled to (#2958), and a save names the copy its card followed to (#2959).
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class ConversationCardBackTest {
    @get:Rule
    val compose = createComposeRule()

    private val core = FakeThreadCore().apply { thread = (1L..12L).map { threadMessage(it) } }
    private val vm by lazy { ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock(), UndoHandOff()) }
    private val handed = mutableListOf<Pair<Long, String>>()

    private class Target : SaveTarget {
        var removed = false

        override suspend fun copy(file: java.io.File) = true

        override suspend fun remove() {
            removed = true
        }
    }

    private fun attachment() = AttachmentInfo(name = "a.pdf", mimeType = "application/pdf", size = 4u, partId = "pgp/1")

    /** The conversation, each card taller than the screen, its Save as registered once it loads, as the real one's. */
    private fun show() {
        compose.setContent {
            MailcraneTheme {
                ConversationScreen(
                    threadId = THREAD,
                    title = "Lunch",
                    onBack = {},
                    onOpenMessage = {},
                    viewModel = vm,
                    expandedBody = { message ->
                        LoadWhenVisible(shown, visible) {
                            registerCardSave(vm.cardSavers, message.id, null) { a, _ ->
                                handed += message.id to a.partId
                            }
                            Box(Modifier.fillMaxWidth().height(2000.dp).testTag("card-${message.id}"))
                        }
                    },
                )
            }
        }
        compose.waitForIdle()
    }

    @Test
    fun aCollapsedCardOffScreenIsOpenedScrolledToAndSaves() {
        show()
        compose.onNodeWithTag("card-12").assertIsDisplayed()
        compose.onNodeWithTag("card-5").assertDoesNotExist()
        val target = Target()
        compose.runOnIdle { vm.saveAttachment(5, attachment(), java.io.File("unused"), target) }
        compose.waitForIdle()
        assertEquals(listOf(5L to "pgp/1"), handed)
        compose.onNodeWithTag("card-5").assertIsDisplayed()
        assertFalse(target.removed)
        assertNull(vm.cardToShow.value)
    }

    @Test
    fun aCardOnScreenIsNotScrolled() {
        show()
        compose.runOnIdle { vm.saveAttachment(12, attachment(), java.io.File("unused"), Target()) }
        compose.waitForIdle()
        assertEquals(listOf(12L to "pgp/1"), handed)
        compose.onNodeWithTag("card-12").assertIsDisplayed()
    }

    @Test
    fun aSaveNamesTheCopyItsCardFollowedTo() {
        val savers = CardSavers()
        val save: CardSave = { _, _ -> }
        var copy by mutableStateOf<Long?>(null)
        var composed by mutableStateOf(true)
        var named = 0L
        compose.setContent { if (composed) named = registerCardSave(savers, 4, copy, save) }
        compose.runOnIdle {
            assertEquals(4L, named)
            copy = 9
        }
        compose.runOnIdle {
            assertEquals("the copy, not the original", 9L, named)
            assertTrue(savers.now(9) === save && savers.now(4) === save)
            composed = false
        }
        compose.runOnIdle {
            assertNull(savers.now(9))
            assertNull(savers.now(4))
        }
    }
}
