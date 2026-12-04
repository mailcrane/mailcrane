package app.mailcrane.work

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
}
