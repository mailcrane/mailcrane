package app.mailcrane.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/** #3025: the Undo of a block takes back all it can, and says when some sender stays blocked. */
class UndoBlockStepsTest {
    private fun entry(value: String) = BlockedEntry(1, BlockedSenderKind.ADDRESS, value)

    private val applied =
        BlockApplied(
            accountIds = listOf(1L),
            messageIds = listOf(3L, 2L),
            added = listOf(entry("ann@example.org"), entry("bob@example.com"), entry("cy@example.net")),
            skippedWaking = 0u,
        )

    @Test
    fun everySenderIsTriedAfterOneFails() {
        val tried = mutableListOf<String>()
        val undone =
            undoBlockSteps(applied, { BulkUndo(it.size.toUInt(), 0u) }) {
                tried += it.value
                if (tried.size == 2) throw BlockFailure.Storage()
            }
        assertEquals(applied.added.map { it.value }, tried)
        assertEquals(BlockUndone(BulkUndo(2u, 0u), stillBlocked = true), undone)
    }

    @Test
    fun whenTheMovesFailNobodyIsUnblocked() {
        val tried = mutableListOf<String>()
        assertThrows(BlockFailure.Storage::class.java) {
            undoBlockSteps(applied, { throw ActionFailure.Storage() }) { tried += it.value }
        }
        assertTrue(tried.isEmpty())
    }
}
