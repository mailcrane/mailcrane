package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #979: a message found in another folder it can't be opened from, or in Trash or Spam, is named with that
 * folder, and Go to opens the folder's list, never the message there.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class MessageMovedTest {
    @get:Rule
    val compose = createComposeRule()

    private val folders =
        listOf(
            FolderSummary(1, "INBOX", FolderRole.INBOX, 0u, 0u),
            FolderSummary(5, "Archive", FolderRole.ARCHIVE, 0u, 0u),
            FolderSummary(6, "Trash", FolderRole.TRASH, 0u, 0u),
            FolderSummary(7, "Spam", FolderRole.SPAM, 0u, 0u),
        )

    private fun show(
        kind: SyncErrorKind,
        movedTo: Long,
        opened: MutableList<Long>,
    ) = compose.setContent {
        MailcraneTheme {
            MessageContent(
                state = MessageState.Failed(kind, movedTo),
                onBack = {},
                onRetry = {},
                onLoadRemoteImages = {},
                inlinePart = { null },
                onOpenLink = {},
                folders = folders,
                onOpenFolder = { opened += it },
            )
        }
    }

    @Test
    fun movedToTrashNamesTrashAndGoesToItsList() {
        val opened = mutableListOf<Long>()
        show(SyncErrorKind.MESSAGE_IN_TRASH, 6, opened)
        compose.onNodeWithText("This message was moved to \u2068Trash\u2069.").assertIsDisplayed()
        compose.onNodeWithText("Go to \u2068Trash\u2069").performClick()
        assertEquals(listOf(6L), opened)
    }

    @Test
    fun movedToSpamSaysSo() {
        show(SyncErrorKind.MESSAGE_IN_SPAM, 7, mutableListOf())
        compose.onNodeWithText("This message was marked as spam and moved to \u2068Spam\u2069.").assertIsDisplayed()
    }

    @Test
    fun movedToAFolderItCantBeOpenedFromNamesIt() {
        val opened = mutableListOf<Long>()
        show(SyncErrorKind.MESSAGE_MOVED, 5, opened)
        compose.onNodeWithText("This message was moved to \u2068Archive\u2069.").assertIsDisplayed()
        compose.onNodeWithText("Go to \u2068Archive\u2069").performClick()
        assertEquals(listOf(5L), opened)
    }
}
