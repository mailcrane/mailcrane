package app.mailcrane.ui.folders

import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.UNIFIED_FOLDER_ID
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** #926: a message opened from a notification or the widget opens in its own folder, the inbox. */
class OpenRequestTest {
    private fun folder(
        id: Long,
        role: FolderRole?,
    ) = FolderSummary(id = id, displayName = "F$id", role = role, depth = 0u, unreadCount = 0u)

    private val inbox = folder(1, FolderRole.INBOX)
    private val archive = folder(2, FolderRole.ARCHIVE)
    private val work = folder(3, null)
    private val folders = listOf(inbox, archive, work)

    @Test
    fun fromAnotherFolderTheInboxIsSelectedFirst() {
        // QA's case: Archive was last shown.
        assertEquals(1L, openRequestFolder(archive, folders))
        assertEquals(1L, openRequestFolder(work, folders))
    }

    @Test
    fun theInboxOrAllInboxesStays() {
        assertNull(openRequestFolder(inbox, folders))
        assertNull(openRequestFolder(folder(UNIFIED_FOLDER_ID, null), folders))
    }

    @Test
    fun withoutAnInboxNothingIsSelectedAndTheMessageStillOpens() {
        assertNull(openRequestFolder(archive, listOf(archive, work)))
    }

    // #934 review: the steps the mailbox takes for a request.

    @Test
    fun fromArchiveTheInboxIsChosenFirstAndTheMessageOpensOnlyThere() {
        assertEquals(OpenStep.SelectFolder(1), openRequestStep(42, routed = false, archive, folders, null))
        assertEquals(OpenStep.Open, openRequestStep(42, routed = true, inbox, folders, null))
    }

    @Test
    fun onAColdStartItWaitsForTheFoldersRatherThanOpeningInTheWrongOne() {
        assertEquals(OpenStep.Wait, openRequestStep(42, routed = false, archive, emptyList(), null))
        // The inbox shown already: nothing to wait for.
        assertEquals(OpenStep.Open, openRequestStep(42, routed = false, inbox, emptyList(), null))
    }

    @Test
    fun onceRoutedAFolderChangeIsTheUsersAndIsNotUndone() {
        assertEquals(OpenStep.Open, openRequestStep(42, routed = true, work, folders, null))
    }

    @Test
    fun aMessageAlreadyOpenOrAnInboxOnlyRequestIsDone() {
        assertEquals(OpenStep.Done, openRequestStep(42, routed = true, inbox, folders, 42))
        assertEquals(OpenStep.Done, openRequestStep(42, routed = false, inbox, folders, 42))
        assertEquals(OpenStep.SelectFolder(1), openRequestStep(0, routed = false, archive, folders, null))
        assertEquals(OpenStep.Done, openRequestStep(0, routed = true, inbox, folders, null))
    }
}
