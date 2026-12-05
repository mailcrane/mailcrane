package app.mailcrane.work

import androidx.work.ListenableWorker
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** #1026: a folder asked for again within 30 seconds isn't queued again. */
class FolderRefresherTest {
    @Test
    fun theSameFolderWithinThirtySecondsIsQueuedOnce() {
        val asked = mutableMapOf<Long, Long>()
        assertTrue(due(asked, 7, now = 1_000))
        assertFalse(due(asked, 7, now = 2_000))
        assertFalse(due(asked, 7, now = 1_000 + FOLDER_REFRESH_DEBOUNCE_MS - 1))
        assertTrue(due(asked, 7, now = 1_000 + FOLDER_REFRESH_DEBOUNCE_MS))
    }

    @Test
    fun otherFoldersArentHeldBack() {
        val asked = mutableMapOf<Long, Long>()
        assertTrue(due(asked, 7, now = 1_000))
        assertTrue(due(asked, 8, now = 1_001))
    }

    @Test
    fun eachFolderHasItsOwnUniqueWork() {
        assertEquals("refresh-folder-7", FolderRefreshWorker.workName(7))
    }

    @Test
    fun aJobForARemovedAccountsFolderEndsQuietly() =
        runTest {
            // #1439: the folder went with its account, so the core finds none.
            val asked = mutableListOf<Long>()
            val result =
                refreshFolder(42) {
                    asked += it
                    throw SyncFailure.Failed(SyncErrorKind.NOT_FOUND)
                }
            assertEquals(listOf(42L), asked)
            assertEquals(ListenableWorker.Result.success(), result)
        }
}
