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
        opened: MutableList<Pair<Long?, Long>>,
        account: Long? = null,
        shown: List<FolderSummary> = folders,
    ) = compose.setContent {
        MailcraneTheme {
            MessageContent(
                state = MessageState.Failed(kind, movedTo, account),
                onBack = {},
                onRetry = {},
                onLoadRemoteImages = {},
                inlinePart = { null },
                onOpenLink = {},
                folders = shown,
                onOpenFolder = { account, folder -> opened += account to folder },
            )
        }
    }

    @Test
    fun movedToTrashNamesTrashAndGoesToItsList() {
        val opened = mutableListOf<Pair<Long?, Long>>()
        show(SyncErrorKind.MESSAGE_IN_TRASH, 6, opened)
        compose.onNodeWithText("This message was moved to \u2068Trash\u2069.").assertIsDisplayed()
        compose.onNodeWithText("Go to \u2068Trash\u2069").performClick()
        assertEquals(listOf<Pair<Long?, Long>>(null to 6L), opened)
    }

    @Test
    fun movedToSpamSaysSo() {
        show(SyncErrorKind.MESSAGE_IN_SPAM, 7, mutableListOf())
        compose.onNodeWithText("This message was marked as spam and moved to \u2068Spam\u2069.").assertIsDisplayed()
    }

    @Test
    fun movedToAFolderItCantBeOpenedFromNamesIt() {
        val opened = mutableListOf<Pair<Long?, Long>>()
        show(SyncErrorKind.MESSAGE_MOVED, 5, opened)
        compose.onNodeWithText("This message was moved to \u2068Archive\u2069.").assertIsDisplayed()
        compose.onNodeWithText("Go to \u2068Archive\u2069").performClick()
        assertEquals(listOf<Pair<Long?, Long>>(null to 5L), opened)
    }

    @Test
    fun movedToAnotherAccountsFolderGoesThereWithThatAccount() {
        // #1856: B's message moved to B's folder 21, which the mailbox of A doesn't have: its list is the one shown.
        val boFolders =
            listOf(
                FolderSummary(20, "INBOX", FolderRole.INBOX, 0u, 0u),
                FolderSummary(21, "Lists", null, 0u, 0u),
            )
        val opened = mutableListOf<Pair<Long?, Long>>()
        show(SyncErrorKind.MESSAGE_MOVED, 21, opened, account = 2, shown = boFolders)
        compose.onNodeWithText("This message was moved to \u2068Lists\u2069.").assertIsDisplayed()
        compose.onNodeWithText("Go to \u2068Lists\u2069").performClick()
        assertEquals(listOf<Pair<Long?, Long>>(2L to 21L), opened)
    }

    @Test
    fun aFolderTheMessagesAccountDoesNotHaveShowsTheGenericError() {
        show(SyncErrorKind.MESSAGE_MOVED, 21, mutableListOf(), account = 2, shown = emptyList())
        compose.onNodeWithText("Go to \u2068Lists\u2069").assertDoesNotExist()
    }
}
