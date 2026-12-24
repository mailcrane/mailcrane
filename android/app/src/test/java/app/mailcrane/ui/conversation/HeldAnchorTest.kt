package app.mailcrane.ui.conversation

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
        assertEquals(0 to 40, anchor.restoreOnRelease(rows, "b"))
    }

    @Test
    fun aHeldCardThatWasNotFirstChangesNothing() {
        val anchor = HeldAnchor()
        anchor.seen("a", 0, emptySet())
        anchor.seen("a", 0, setOf("b"))
        assertNull(anchor.restoreOnRelease(rows, "a"))
    }

    @Test
    fun aListTheUserScrolledIsLeftWhereTheyPutIt() {
        val anchor = HeldAnchor()
        anchor.seen("a", 0, emptySet())
        anchor.seen("b", 0, setOf("a"))
        anchor.userScrolled(setOf("a"))
        assertNull(anchor.restoreOnRelease(rows, "c"))
    }

    @Test
    fun aCardThatLeftTheListIsNotRestored() {
        val anchor = HeldAnchor()
        anchor.seen("a", 0, emptySet())
        anchor.seen("b", 0, setOf("a"))
        assertNull(anchor.restoreOnRelease(listOf("b", "c"), "b"))
    }

    @Test
    fun aListAlreadyThereIsLeftAlone() {
        val anchor = HeldAnchor()
        anchor.seen("a", 0, emptySet())
        anchor.seen("b", 0, setOf("a"))
        assertNull(anchor.restoreOnRelease(rows, "a"))
    }

    /** Self-review: a second hold after a scroll must not pull the list back to the first one's card. */
    @Test
    fun aSecondHoldAfterAScrollDoesNotPullTheListBack() {
        val anchor = HeldAnchor()
        anchor.seen("a", 40, emptySet())
        anchor.seen("b", 0, setOf("a"))
        anchor.userScrolled(setOf("a"))
        assertNull(anchor.restoreOnRelease(rows, "c"))
        // Held again with no layout in between: the list shows c, so nothing is kept.
        anchor.seen("c", 0, setOf("a"))
        assertNull(anchor.restoreOnRelease(rows, "c"))
    }

    /** Self-review: a fling already running when the hold starts is the user's. */
    @Test
    fun aFlingRunningAsTheHoldStartsIsLeftAlone() {
        val anchor = HeldAnchor()
        anchor.seen("a", 40, emptySet())
        anchor.seen("b", 0, setOf("a"), scrolling = true)
        assertNull(anchor.restoreOnRelease(rows, "c"))
    }

    @Test
    fun theNextHoldStartsFresh() {
        val anchor = HeldAnchor()
        anchor.seen("a", 40, emptySet())
        anchor.seen("b", 0, setOf("a"))
        anchor.restoreOnRelease(rows, "b")
        anchor.seen("b", 0, emptySet())
        anchor.seen("c", 0, setOf("b"))
        assertEquals(1 to 0, anchor.restoreOnRelease(rows, "c"))
    }
}
