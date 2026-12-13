package app.mailcrane.ui.search

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.R
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.MessageAction
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.ServerSearchResult
import app.mailcrane.core.UNIFIED_FOLDER_ID
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.settings.SwipeAction
import app.mailcrane.ui.messagelist.TestUndoClock
import app.mailcrane.ui.messagelist.UndoHandOff
import app.mailcrane.ui.messagelist.UndoOffer
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.flow.MutableSharedFlow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

private const val ACCOUNT = 1L
private const val OTHER_ACCOUNT = 2L

/** A core that finds nothing and records the Undos asked for (#1369). */
private class UndoRecordingCore : MailboxCore {
    override val events = MutableSharedFlow<CoreEvent>(extraBufferCapacity = 8)
    val undoAsked = mutableListOf<Long>()

    override suspend fun undoAction(messageId: Long): Boolean {
        undoAsked += messageId
        return true
    }

    override suspend fun listMessages(
        folderId: Long,
        offset: Int,
        limit: Int,
    ) = emptyList<MessageSummary>()

    override suspend fun syncFolder(folderId: Long) = Unit

    override suspend fun loadOlder(
        folderId: Long,
        count: Int,
    ) = 0

    override suspend fun refreshFolders(accountId: Long): Long? = null

    override suspend fun listFolders(accountId: Long) = emptyList<FolderSummary>()

    override suspend fun swipeAction(
        messageId: Long,
        action: MessageAction,
        undoable: Boolean,
    ) = Unit

    override suspend fun searchMessages(
        accountId: Long,
        folderId: Long?,
        query: String,
        limit: Int,
        offset: Int,
    ) = emptyList<MessageSummary>()

    override suspend fun searchServer(
        folderId: Long,
        query: String,
    ) = ServerSearchResult(false, 0u, emptyList())

    override suspend fun searchAllAccounts(
        query: String,
        limit: Int,
        offset: Int,
    ) = emptyList<MessageSummary>()
}

/** #1369: a result archived or deleted in the reader offers its Undo back on the search screen, as the list does. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class SearchUndoHandOffTest {
    @get:Rule
    val compose = createComposeRule()

    private fun string(id: Int) = RuntimeEnvironment.getApplication().getString(id)

    private fun showSearch(
        core: MailboxCore,
        handOff: UndoHandOff,
        folderId: Long = 7,
    ) {
        val vm = SearchViewModel(core, FakeAppSettings(), ACCOUNT, folderId, TestUndoClock(), handOff)
        compose.setContent {
            MailcraneTheme {
                SearchScreen(
                    accountId = ACCOUNT,
                    folderId = folderId,
                    onOpenMessage = {},
                    onBack = {},
                    onOpenDraft = {},
                    viewModel = vm,
                )
            }
        }
        compose.waitForIdle()
    }

    @Test
    fun theReadersUndoShowsOnSearchAndUndoesOnce() {
        val core = UndoRecordingCore()
        val handOff = UndoHandOff()
        showSearch(core, handOff)
        compose.runOnIdle { handOff.handToList(UndoOffer(42, SwipeAction.ARCHIVE, 0), ACCOUNT) }
        compose.waitForIdle()
        compose.onNodeWithText(string(R.string.swipe_archived)).assertIsDisplayed()
        assertNull("taken by search, so the list won't show it again", handOff.pending.value)
        compose.onNodeWithText(string(R.string.undo_send_undo)).performClick()
        compose.waitForIdle()
        assertEquals(listOf(42L), core.undoAsked)
    }

    @Test
    fun aOneAccountSearchLeavesAnotherAccountsUndoForTheList() {
        val handOff = UndoHandOff()
        showSearch(UndoRecordingCore(), handOff)
        compose.runOnIdle { handOff.handToList(UndoOffer(42, SwipeAction.ARCHIVE, 0), OTHER_ACCOUNT) }
        compose.waitForIdle()
        assertNotNull("still waiting for the list", handOff.pending.value)
        compose.onNodeWithText(string(R.string.swipe_archived)).assertDoesNotExist()
    }

    @Test
    fun aSearchOfEveryAccountTakesAnyAccountsUndo() {
        val handOff = UndoHandOff()
        showSearch(UndoRecordingCore(), handOff, folderId = UNIFIED_FOLDER_ID)
        compose.runOnIdle { handOff.handToList(UndoOffer(42, SwipeAction.DELETE, 0), OTHER_ACCOUNT) }
        compose.waitForIdle()
        compose.onNodeWithText(string(R.string.swipe_deleted)).assertIsDisplayed()
        assertNull(handOff.pending.value)
    }

    @Test
    fun aLateRefusalHandedWhileSearchShowsIsSaidThere() {
        val handOff = UndoHandOff()
        showSearch(UndoRecordingCore(), handOff)
        compose.runOnIdle { handOff.notice(R.string.action_not_applied, ACCOUNT, 0) }
        compose.waitForIdle()
        compose.onNodeWithText(string(R.string.action_not_applied)).assertIsDisplayed()
        assertNull(handOff.notice.value)
    }

    /** #1369 review: leaving search while the reader's Undo shows hands it on to the list for its time left. */
    @Test
    fun leavingSearchHandsItsUndoToTheList() {
        val handOff = UndoHandOff()
        val vm = SearchViewModel(UndoRecordingCore(), FakeAppSettings(), ACCOUNT, 7, TestUndoClock(), handOff)
        var shown by mutableStateOf(true)
        compose.setContent {
            MailcraneTheme {
                if (shown) {
                    SearchScreen(
                        accountId = ACCOUNT,
                        folderId = 7,
                        onOpenMessage = {},
                        onBack = {},
                        onOpenDraft = {},
                        viewModel = vm,
                    )
                }
            }
        }
        compose.waitForIdle()
        val offer = UndoOffer(42, SwipeAction.ARCHIVE, 0)
        compose.runOnIdle { handOff.handToList(offer, ACCOUNT) }
        compose.waitForIdle()
        assertNull(handOff.pending.value)
        compose.runOnIdle { shown = false }
        compose.waitForIdle()
        assertEquals(offer, handOff.pending.value?.offer)
        assertNull("and isn't held by search meanwhile", vm.undoOffer.value)
    }
}
