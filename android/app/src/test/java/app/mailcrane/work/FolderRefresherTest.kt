package app.mailcrane.work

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
}
