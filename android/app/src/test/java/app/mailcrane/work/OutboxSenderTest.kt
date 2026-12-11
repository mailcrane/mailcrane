package app.mailcrane.work

import app.mailcrane.core.OutboxStatus
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test

class OutboxSenderTest {
    /**
     * #1417: the Sent copies are saved through the app's core, so their events reach the lists it shows (a
     * separate engine dropped them), and the outbox is told afterwards.
     */
    @Test
    fun sentCopiesAreSavedOnTheAppsCore() =
        runTest {
            val core = FakeSnoozes()
            val changed = mutableListOf<Long>()
            saveSentCopies(core, 1) {
                core.calls += "changed $it"
                changed += it
            }
            assertEquals(listOf("replay 1", "changed 1"), core.calls)
            assertEquals(listOf(1L), changed)
        }

    /** A replay that can't finish (actions left) still tells the outbox: the sent row has left it. */
    @Test
    fun theOutboxIsToldEvenWithActionsLeft() =
        runTest {
            val core = FakeSnoozes().apply { left = 2u }
            val changed = mutableListOf<Long>()
            saveSentCopies(core, 7) { changed += it }
            assertEquals(listOf("replay 7"), core.calls)
            assertEquals(listOf(7L), changed)
        }

    /**
     * #1947 review, #1948: a pass that leaves only held messages ("sending", waiting for their Sent check) saves the
     * Sent copies of what did go out, once, and the loop goes on to check the held ones again. Before, copies waited
     * for nothing to be left, up to a day.
     */
    @Test
    fun onlyHeldMailLeftSavesTheSentCopiesOnceAndKeepsLooping() {
        fun status(
            remaining: UInt,
            held: UInt,
        ) = OutboxStatus(remaining, held, null)
        assertEquals(AfterPass.SAVE_AND_STOP, afterPass(status(0u, 0u), savedWhileHeld = false))
        assertEquals(AfterPass.SAVE_AND_STOP, afterPass(status(0u, 0u), savedWhileHeld = true))
        assertEquals(AfterPass.SAVE_AND_WAIT, afterPass(status(1u, 1u), savedWhileHeld = false))
        assertEquals(AfterPass.WAIT, afterPass(status(1u, 1u), savedWhileHeld = true))
        assertEquals(AfterPass.WAIT, afterPass(status(2u, 1u), savedWhileHeld = false))
        assertEquals(AfterPass.WAIT, afterPass(null, savedWhileHeld = false))
    }
}
