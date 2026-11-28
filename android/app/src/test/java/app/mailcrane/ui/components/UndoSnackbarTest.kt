package app.mailcrane.ui.components

import androidx.compose.material3.SnackbarHostState
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

private const val WINDOW = 5_000L

private data class Offer(
    val text: String,
    val at: Long,
)

/**
 * The snackbar side of #656 on the test scheduler's clock: each Undo runs from its own action, and a newer
 * offer replaces the one on screen.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class UndoSnackbarTest {
    private class Screen(
        scope: TestScope,
    ) {
        val snackbar = SnackbarHostState()
        val offers = MutableStateFlow<Offer?>(null)
        val undone = mutableListOf<Offer>()
        val done = mutableListOf<Offer>()
        val job =
            scope.launch {
                followUndoOffers(
                    offers = offers,
                    timeLeft = { undoTimeLeft(it.at, scope.testScheduler.currentTime, WINDOW) },
                    show = { offer, left -> snackbar.showUndo(offer.text, "Undo", left) },
                    onUndo = { undone += it },
                    onDone = {
                        done += it
                        offers.compareAndSet(it, null)
                    },
                )
            }

        val showing: String? get() = snackbar.currentSnackbarData?.visuals?.message
    }

    @Test
    fun aSingleOfferShowsForTheFullWindow() =
        runTest {
            val screen = Screen(this)
            screen.offers.value = Offer("deleted", 0)
            runCurrent()
            advanceTimeBy(WINDOW - 1)
            runCurrent()
            assertEquals("deleted", screen.showing)
            advanceTimeBy(1)
            runCurrent()
            assertNull(screen.showing)
            assertEquals(listOf(Offer("deleted", 0)), screen.done)
            screen.job.cancel()
        }

    @Test
    fun aNewerOfferReplacesTheOneShowingAndKeepsItsOwnWindow() =
        runTest {
            val screen = Screen(this)
            screen.offers.value = Offer("first", 0)
            runCurrent()
            assertEquals("first", screen.showing)
            advanceTimeBy(1_000)
            screen.offers.value = Offer("second", 1_000)
            runCurrent()
            assertEquals("the first goes when the second comes", "second", screen.showing)
            advanceTimeBy(WINDOW - 1)
            runCurrent()
            assertEquals("second", screen.showing)
            advanceTimeBy(1)
            runCurrent()
            assertNull("gone exactly a window after its own action", screen.showing)
            assertEquals(listOf(Offer("second", 1_000)), screen.done)
            assertTrue(screen.undone.isEmpty())
            screen.job.cancel()
        }

    @Test
    fun undoTakesBackTheOfferShownNeverTheReplacedOne() =
        runTest {
            val screen = Screen(this)
            screen.offers.value = Offer("first", 0)
            runCurrent()
            advanceTimeBy(1_000)
            screen.offers.value = Offer("second", 1_000)
            runCurrent()
            screen.snackbar.currentSnackbarData?.performAction()
            runCurrent()
            assertEquals(listOf(Offer("second", 1_000)), screen.undone)
            assertNull(screen.showing)
            screen.job.cancel()
        }

    @Test
    fun anOfferWhoseWindowHasPassedIsNotShown() =
        runTest {
            val screen = Screen(this)
            advanceTimeBy(WINDOW + 200)
            // Made at 0, reaching the screen only now (a long recomposition, a screen coming back).
            screen.offers.value = Offer("late", 0)
            runCurrent()
            assertNull(screen.showing)
            assertEquals(listOf(Offer("late", 0)), screen.done)
            screen.job.cancel()
        }

    @Test
    fun timeLeftRunsFromTheActionAndNeverExceedsTheWindow() {
        assertEquals(WINDOW, undoTimeLeft(offeredAt = 100, now = 100, windowMs = WINDOW))
        assertEquals(WINDOW - 1_000, undoTimeLeft(offeredAt = 100, now = 1_100, windowMs = WINDOW))
        assertEquals(0L, undoTimeLeft(offeredAt = 100, now = 100 + WINDOW, windowMs = WINDOW))
        assertEquals(0L, undoTimeLeft(offeredAt = 100, now = 100 + 3 * WINDOW, windowMs = WINDOW))
        // A clock behind the offer (a saved send restored after a reboot): the action may be gone.
        assertEquals(0L, undoTimeLeft(offeredAt = 10_000, now = 50, windowMs = WINDOW))
    }
}
