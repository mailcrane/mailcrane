package app.mailcrane.core

import org.junit.Assert.assertEquals
import org.junit.Test

/** #792: a failed read gives back what was read before, never an empty "nothing there". */
class LastGoodTest {
    @Test
    fun aFailureGivesBackTheLastGoodValueAndIsReported() {
        val failures = mutableListOf<SyncFailure>()
        val ids = LastGood(emptyList<Long>()) { failures += it }
        assertEquals(listOf(1L, 2L), ids.read { listOf(1L, 2L) })
        assertEquals("kept", listOf(1L, 2L), ids.read { throw SyncFailure.Failed(SyncErrorKind.STORAGE) })
        assertEquals(1, failures.size)
        assertEquals("a successful empty read is real", emptyList<Long>(), ids.read { emptyList() })
    }
}
