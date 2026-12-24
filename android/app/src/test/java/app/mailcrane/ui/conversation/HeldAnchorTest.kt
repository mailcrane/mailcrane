package app.mailcrane.ui.conversation

import androidx.compose.runtime.saveable.SaverScope
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** #2870 finding 1: where the list goes back to once a card held away (no height) comes back ([HeldAnchor]). */
class HeldAnchorTest {
    private val rows = listOf<Any>("a", "b", "c")

    @Test
    fun aHeldFirstCardBringsTheListBackToIt() {
        val anchor = HeldAnchor()
        anchor.seen("a", 40, emptySet())
        // The hold starts; the layout then moves the anchor to the next row.
        anchor.seen("b", 0, setOf("a"))
        anchor.seen("b", 0, setOf("a"))
        assertEquals(0 to 40, anchor.restoreOnRelease(rows, "b" to 0))
    }

    @Test
    fun aHeldCardThatWasNotFirstChangesNothing() {
        val anchor = HeldAnchor()
        anchor.seen("a", 0, emptySet())
        anchor.seen("a", 0, setOf("b"))
        assertNull(anchor.restoreOnRelease(rows, "a" to 0))
    }

    @Test
    fun aListTheUserScrolledIsLeftWhereTheyPutIt() {
        val anchor = HeldAnchor()
        anchor.seen("a", 0, emptySet())
        anchor.seen("b", 0, setOf("a"))
        anchor.userScrolled(setOf("a"))
        assertNull(anchor.restoreOnRelease(rows, "c" to 0))
    }

    @Test
    fun aCardThatLeftTheListIsNotRestored() {
        val anchor = HeldAnchor()
        anchor.seen("a", 0, emptySet())
        anchor.seen("b", 0, setOf("a"))
        assertNull(anchor.restoreOnRelease(listOf("b", "c"), "b" to 0))
    }

    @Test
    fun aListAlreadyThereIsLeftAlone() {
        val anchor = HeldAnchor()
        anchor.seen("a", 0, emptySet())
        anchor.seen("b", 0, setOf("a"))
        assertNull(anchor.restoreOnRelease(rows, "a" to 0))
    }

    /** Self-review: a second hold after a scroll must not pull the list back to the first one's card. */
    @Test
    fun aSecondHoldAfterAScrollDoesNotPullTheListBack() {
        val anchor = HeldAnchor()
        anchor.seen("a", 40, emptySet())
        anchor.seen("b", 0, setOf("a"))
        anchor.userScrolled(setOf("a"))
        assertNull(anchor.restoreOnRelease(rows, "c" to 0))
        // Held again with no layout in between: the list shows c, so nothing is kept.
        anchor.seen("c", 0, setOf("a"))
        assertNull(anchor.restoreOnRelease(rows, "c" to 0))
    }

    /** Self-review: a fling already running when the hold starts is the user's. */
    @Test
    fun aFlingRunningAsTheHoldStartsIsLeftAlone() {
        val anchor = HeldAnchor()
        anchor.seen("a", 40, emptySet())
        anchor.seen("b", 0, setOf("a"), scrolling = true)
        assertNull(anchor.restoreOnRelease(rows, "c" to 0))
    }

    /** Review of #2909: a release that moved nothing still gives the next hold its start, with no `seen` between. */
    @Test
    fun aHoldRightAfterAReleaseThatMovedNothingStillKeepsTheAnchor() {
        val anchor = HeldAnchor()
        anchor.seen("a", 40, emptySet())
        // The release at the screen's start: nothing kept, the list shows a at 40.
        assertNull(anchor.restoreOnRelease(rows, "a" to 40))
        // The first layout under a hold: a has no height, the list shows b.
        anchor.seen("b", 0, setOf("a"))
        assertEquals(0 to 40, anchor.restoreOnRelease(rows, "b" to 0))
    }

    @Test
    fun theNextHoldStartsFresh() {
        val anchor = HeldAnchor()
        anchor.seen("a", 40, emptySet())
        anchor.seen("b", 0, setOf("a"))
        anchor.restoreOnRelease(rows, "b" to 0)
        anchor.seen("b", 0, emptySet())
        anchor.seen("c", 0, setOf("b"))
        assertEquals(1 to 0, anchor.restoreOnRelease(rows, "c" to 0))
    }

    /** #2914: with A then B held, A's hold ending gives A's place back at once, while B is still held. */
    @Test
    fun theFirstHoldEndingRestoresAtOnceWhileTheSecondIsHeld() {
        val anchor = HeldAnchor()
        anchor.seen("a", 40, emptySet())
        // A is held: it has no height, b is first.
        anchor.seen("b", 0, setOf("a"))
        // B is held too: c is first.
        anchor.seen("c", 0, setOf("a", "b"))
        assertEquals(0 to 40, anchor.release(setOf("a"), setOf("b"), rows, "c" to 0))
        // B's place was taken while A was away: A is back above it, so B's end moves nothing (no jump seconds later).
        anchor.seen("a", 40, setOf("b"))
        assertNull(anchor.release(setOf("b"), emptySet(), rows, "a" to 40))
    }

    /** #2914: with A then B held, B ending first gives B's place back, and A's end then gives A's. */
    @Test
    fun eachHoldRestoresItsOwnPlaceAsItEnds() {
        val anchor = HeldAnchor()
        anchor.seen("a", 40, emptySet())
        anchor.seen("b", 0, setOf("a"))
        anchor.seen("c", 0, setOf("a", "b"))
        assertEquals(1 to 0, anchor.release(setOf("b"), setOf("a"), rows, "c" to 0))
        anchor.seen("b", 0, setOf("a"))
        assertEquals(0 to 40, anchor.release(setOf("a"), emptySet(), rows, "b" to 0))
    }

    /** #2914: both holds ending in the same frame give back the place from before the first. */
    @Test
    fun twoHoldsEndingTogetherRestoreTheFirstPlace() {
        val anchor = HeldAnchor()
        anchor.seen("a", 40, emptySet())
        anchor.seen("b", 0, setOf("a"))
        anchor.seen("c", 0, setOf("a", "b"))
        assertEquals(0 to 40, anchor.release(setOf("a", "b"), emptySet(), rows, "c" to 0))
    }

    /** #2914: a scroll during the first hold cancels that hold's place; the second, held after it, keeps its own. */
    @Test
    fun aScrollCancelsOnlyTheHoldsItHappenedDuring() {
        val rows = listOf<Any>("a", "b", "c", "d")
        val anchor = HeldAnchor()
        anchor.seen("a", 40, emptySet())
        anchor.seen("b", 0, setOf("a"))
        anchor.userScrolled(setOf("a"))
        // The user left c first, then holds it too: d is first.
        anchor.seen("c", 10, setOf("a"))
        anchor.seen("d", 0, setOf("a", "c"))
        // A's place went with the scroll; C's, taken after it, stays.
        assertNull(anchor.release(setOf("a"), setOf("c"), rows, "d" to 0))
        assertEquals(2 to 10, anchor.release(setOf("c"), emptySet(), rows, "d" to 0))
    }

    /** #2914: a held card that left the list (deleted) restores nothing, and the other hold keeps its place. */
    @Test
    fun aHoldOnACardThatLeftTheListRestoresNothing() {
        val anchor = HeldAnchor()
        anchor.seen("a", 40, emptySet())
        anchor.seen("b", 0, setOf("a"))
        anchor.seen("c", 0, setOf("a", "b"))
        assertNull(anchor.release(setOf("a"), setOf("b"), listOf("b", "c"), "c" to 0))
        assertEquals(0 to 0, anchor.release(setOf("b"), emptySet(), listOf("b", "c"), "c" to 0))
    }

    /** #2914: a rotation during "Delete for good?" keeps the place taken before it. */
    @Test
    fun theKeptPlaceSurvivesARotation() {
        val before = HeldAnchor()
        before.seen(7L, 40, emptySet())
        before.seen(8L, 0, setOf(7L))
        val after = rotate(before)
        // The new screen's first layout, still under the hold: the hold isn't taken as new.
        after.seen(8L, 0, setOf(7L))
        assertEquals(0 to 40, after.restoreOnRelease(listOf(7L, 8L, 9L), 8L to 0))
    }

    /** #2914: two rotations in a row, and one with nothing held, keep what there is and add nothing. */
    @Test
    fun rotationsTwiceAndWithNothingHeld() {
        val idle = rotate(HeldAnchor().apply { seen(7L, 40, emptySet()) })
        assertNull(idle.restoreOnRelease(listOf(7L, 8L), 7L to 40))
        val before = HeldAnchor()
        before.seen(7L, 40, emptySet())
        before.seen(8L, 0, setOf(7L))
        val after = rotate(rotate(before))
        after.seen(8L, 0, setOf(7L))
        assertEquals(0 to 40, after.restoreOnRelease(listOf(7L, 8L), 8L to 0))
    }

    /** #2914: a saved state that doesn't read back (process death, another version) starts afresh, never throws. */
    @Test
    fun aSavedStateThatDoesNotReadBackIsDropped() {
        val broken =
            listOf<Any>(
                "junk",
                listOf(1, 2),
                // A kept place cut short.
                arrayListOf(7L, 40, arrayListOf<Any>(), arrayListOf(7L), arrayListOf(7L, 40)),
            )
        for (saved in broken) {
            val anchor = HeldAnchor.saver.restore(saved)!!
            anchor.seen(8L, 0, setOf(7L))
            assertNull(anchor.restoreOnRelease(listOf(7L, 8L), 8L to 0))
        }
    }

    /** Self-review of #2914: a hold that ended during a rotation leaves no stale place for the card's next hold. */
    @Test
    fun aHoldThatEndedDuringARotationLeavesNoPlaceBehind() {
        val before = HeldAnchor()
        before.seen(7L, 40, emptySet())
        before.seen(8L, 0, setOf(7L))
        // The refusal came while the screen was rebuilt: the new one starts with nothing held.
        val after = rotate(before)
        after.forgetAllBut(emptySet())
        after.seen(9L, 0, emptySet())
        // Held again while 9 is first: no place, so its end moves nothing.
        after.seen(9L, 0, setOf(7L))
        assertNull(after.restoreOnRelease(listOf(7L, 8L, 9L), 9L to 0))
    }

    /** Self-review of #2914: a hold still running across the rotation keeps its place. */
    @Test
    fun aHoldStillRunningKeepsItsPlaceAfterForgetting() {
        val before = HeldAnchor()
        before.seen(7L, 40, emptySet())
        before.seen(8L, 0, setOf(7L))
        val after = rotate(before)
        after.forgetAllBut(setOf(7L))
        after.seen(8L, 0, setOf(7L))
        assertEquals(0 to 40, after.restoreOnRelease(listOf(7L, 8L), 8L to 0))
    }

    /**
     * Review of #2926: a hold that started and ended while the screen waited on a frame sent it no new held set, yet the
     * anchor still names it ended, so its place goes and the card's next hold gets no stale one.
     */
    @Test
    fun aHoldThatStartedAndEndedUnwatchedIsStillReleased() {
        val anchor = HeldAnchor()
        anchor.seen("a", 40, emptySet())
        anchor.seen("b", 0, setOf("a"))
        assertEquals(emptySet<Any>(), anchor.ended(setOf("a")))
        // The held set went {a} and back to {} while the screen waited: what it saw last is {} again.
        assertEquals(setOf<Any>("a"), anchor.ended(emptySet()))
        assertEquals(0 to 40, anchor.release(anchor.ended(emptySet()), emptySet(), rows, "b" to 0))
        assertEquals(emptySet<Any>(), anchor.ended(emptySet()))
        // The user is at c when a is held again: a isn't first, so its end moves nothing.
        anchor.seen("c", 0, emptySet())
        anchor.seen("c", 0, setOf("a"))
        assertNull(anchor.release(anchor.ended(emptySet()), emptySet(), rows, "c" to 0))
    }

    /** Review of #2926: two holds, and the first ends during a rotation: the second, still held, keeps its place. */
    @Test
    fun aHoldStillRunningKeepsItsPlaceWhenAnotherEndedDuringARotation() {
        val before = HeldAnchor()
        before.seen(7L, 40, emptySet())
        // 7 is held: 8 is first, then 8 is held too: 9 is first. 8's place was taken while 7 was away.
        before.seen(8L, 12, setOf(7L))
        before.seen(9L, 0, setOf(7L, 8L))
        // 7's hold ended while the screen was rebuilt; 8's still runs.
        val after = rotate(before)
        after.forgetAllBut(setOf(8L))
        after.seen(9L, 0, setOf(8L))
        assertEquals(setOf<Any>(8L), after.ended(emptySet()))
        assertEquals(1 to 12, after.release(after.ended(emptySet()), emptySet(), listOf(7L, 8L, 9L), 9L to 0))
    }

    private fun rotate(anchor: HeldAnchor): HeldAnchor {
        val saved = with(HeldAnchor.saver) { SaverScope { true }.save(anchor) }!!
        return HeldAnchor.saver.restore(saved)!!
    }
}
