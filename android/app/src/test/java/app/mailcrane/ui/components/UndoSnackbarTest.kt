package app.mailcrane.ui.components

import androidx.compose.material3.SnackbarHostState
import app.mailcrane.core.UNDO_HOLD_MS
import app.mailcrane.core.UNDO_WINDOW_MS
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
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
    /** The list: [offers] lives in its ViewModel; [job] is the list's composition, which can [leave]. */
    private class Screen(
        private val scope: TestScope,
    ) {
        val snackbar = SnackbarHostState()
        val offers = MutableStateFlow<Offer?>(null)
        val undone = mutableListOf<Offer>()
        val done = mutableListOf<Offer>()
        var job = open()

        fun open(): Job =
            scope.launch {
                followUndoOffers(
                    offers = offers,
                    timeLeft = { undoTimeLeft(it.at, scope.testScheduler.currentTime, WINDOW) },
                    show = { offer, left ->
                        snackbar.showUndo(offer.text, "Undo", left, offer, clock = { scope.testScheduler.currentTime })
                    },
                    onUndo = { undone += it },
                    onDone = {
                        done += it
                        offers.compareAndSet(it, null)
                    },
                    dismissShowing = snackbar::dismissShownUndo,
                )
            }

        /** Another screen replaces the list (single pane: a message opened). */
        fun leave() = job.cancel()

        fun comeBack() {
            job = open()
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
            // The replaced one ends too (dismissed, not cancelled), so a tap on it would still count.
            assertEquals(listOf(Offer("first", 0), Offer("second", 1_000)), screen.done)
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

    /**
     * #1135 self-review: [UndoSnackbarHost] tells of a tap at the click, so a snackbar fading out after its window
     * ended (replaced, or timed out) must say so, or a tap on it would undo a replaced offer.
     */
    @Test
    fun anUndoEndsWhenReplacedOrTimedOutAndNotBefore() =
        runTest {
            val screen = Screen(this)
            screen.offers.value = Offer("first", 0)
            runCurrent()
            val first = screen.snackbar.currentSnackbarData!!.visuals as UndoVisuals
            assertEquals("showing, so a tap counts", false, first.ended)
            screen.offers.value = Offer("second", 0)
            runCurrent()
            assertEquals("ended once replaced", true, first.ended)
            val second = screen.snackbar.currentSnackbarData!!.visuals as UndoVisuals
            assertEquals(false, second.ended)
            advanceTimeBy(WINDOW - 1)
            assertTrue("a tap counts until its deadline", second.open)
            advanceTimeBy(1)
            // #1147 review: the timeout hasn't run yet (nothing due at WINDOW has), but a tap no longer counts.
            assertEquals(false, second.ended)
            assertEquals("closed at its deadline", false, second.open)
            runCurrent()
            assertEquals("ended when its window is over", true, second.ended)
            screen.job.cancel()
        }

    @Test
    fun anUndoTappedAsANewerOfferArrivesIsNotLost() =
        runTest {
            // #679 review: the tap and the newer offer in the same frame.
            val screen = Screen(this)
            screen.offers.value = Offer("first", 0)
            runCurrent()
            screen.snackbar.currentSnackbarData?.performAction()
            screen.offers.value = Offer("second", 0)
            runCurrent()
            assertEquals("the tapped Undo still runs", listOf(Offer("first", 0)), screen.undone)
            assertEquals("and the newer one shows", "second", screen.showing)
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
    fun anOfferComesBackForWhatIsLeftWhenTheListDoes() =
        runTest {
            // #680: swipe-delete, open a message at 1 s, Back at 3 s.
            val screen = Screen(this)
            screen.offers.value = Offer("deleted", 0)
            runCurrent()
            advanceTimeBy(1_000)
            screen.leave()
            runCurrent()
            assertNull("gone with the list", screen.showing)
            assertTrue("not handed back: it never finished", screen.done.isEmpty())
            advanceTimeBy(2_000)
            screen.comeBack()
            runCurrent()
            assertEquals("shown again on return", "deleted", screen.showing)
            advanceTimeBy(WINDOW - 3_000 - 1)
            runCurrent()
            assertEquals("deleted", screen.showing)
            advanceTimeBy(1)
            runCurrent()
            assertNull("only for the 2 s left", screen.showing)
            screen.job.cancel()
        }

    @Test
    fun undoAfterComingBackTakesTheActionBack() =
        runTest {
            val screen = Screen(this)
            screen.offers.value = Offer("deleted", 0)
            runCurrent()
            advanceTimeBy(1_000)
            screen.leave()
            advanceTimeBy(2_000)
            screen.comeBack()
            runCurrent()
            screen.snackbar.currentSnackbarData?.performAction()
            runCurrent()
            assertEquals(listOf(Offer("deleted", 0)), screen.undone)
            screen.job.cancel()
        }

    @Test
    fun comingBackAfterTheWindowShowsNothing() =
        runTest {
            val screen = Screen(this)
            screen.offers.value = Offer("deleted", 0)
            runCurrent()
            advanceTimeBy(1_000)
            screen.leave()
            advanceTimeBy(WINDOW)
            screen.comeBack()
            runCurrent()
            assertNull(screen.showing)
            assertTrue(screen.undone.isEmpty())
            screen.job.cancel()
        }

    @Test
    fun recentKeysRunEachOnceAndKeepOnlyTheLastFew() {
        val keys = RecentKeys<Int>(size = 2)
        assertTrue(keys.add(1))
        assertFalse("asked twice, run once", keys.add(1))
        keys.add(2)
        keys.add(3)
        assertTrue("forgotten past its size", keys.add(1))
        assertFalse(keys.add(3))
    }

    @Test
    fun anUndoShownIsAlwaysOneTheCoreCanStillTakeBack() {
        // The core holds an undoable action for UNDO_HOLD_MS from when it was queued (#640); the snackbar
        // lasts at most UNDO_WINDOW_MS from the same moment (#656).
        assertTrue(UNDO_WINDOW_MS < UNDO_HOLD_MS)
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
