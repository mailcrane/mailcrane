package app.mailcrane.ui.messagelist

import org.junit.Assert.assertEquals
import org.junit.Test

/** Drag to select's range and auto-scroll rules (#554), without a screen. */
class DragSelectTest {
    private val m1 = RowTarget.Message(1)
    private val m2 = RowTarget.Message(2)
    private val t3 = RowTarget.Thread(3)
    private val m4 = RowTarget.Message(4)
    private val m5 = RowTarget.Message(5)
    private val order = listOf(m1, m2, t3, m4, m5)

    @Test
    fun rowsBetweenWorksEitherWayRound() {
        assertEquals(listOf(m2, t3, m4), rowsBetween(order, m2, m4))
        assertEquals(listOf(m2, t3, m4), rowsBetween(order, m4, m2))
        assertEquals(listOf(t3), rowsBetween(order, t3, t3))
        assertEquals(emptyList<RowTarget>(), rowsBetween(order, m2, RowTarget.Message(99)))
    }

    @Test
    fun aRangeAddsToWhatWasAlreadySelected() {
        // Mixed: message 5 was selected before the drag, conversation 3 wasn't.
        val base = Selected(messages = setOf(5L), threads = emptySet())
        val after = rangeSelection(order, base, m2, m4, select = true)
        assertEquals(Selected(setOf(2L, 4L, 5L), setOf(3L)), after)
    }

    @Test
    fun draggingBackGivesBackTheRowsPassed() {
        val base = Selected(emptySet(), emptySet())
        // Out to row 5, then back to row 3: worked out from the base each time.
        rangeSelection(order, base, m2, m5, select = true)
        val back = rangeSelection(order, base, m2, t3, select = true)
        assertEquals(Selected(setOf(2L), setOf(3L)), back)
    }

    @Test
    fun startingOnASelectedRowDeselects() {
        val base = Selected(setOf(1L, 2L, 4L), setOf(3L))
        val after = rangeSelection(order, base, m4, m2, select = false)
        assertEquals(Selected(setOf(1L), emptySet()), after)
    }

    @Test
    fun aShortListNeverScrollsTheWrongWay() {
        // 100 px tall with 64 px edges: the zones overlap. The lower half only scrolls down.
        assertEquals(true, edgeScrollSpeed(70f, 100f, 64f, 20f) > 0f)
        assertEquals(true, edgeScrollSpeed(30f, 100f, 64f, 20f) < 0f)
    }

    @Test
    fun aLongPressOnAnEdgeRowDoesNotScrollUntilTheFingerMoves() {
        // Long-pressed at y = 990 of 1000 (inside the bottom edge): still within the slop, no scroll.
        assertEquals(0f, dragScrollSpeed(990f, 995f, 1000f, 100f, 20f, 8f), 0f)
        // Moved past the slop: the edge rule applies.
        assertEquals(true, dragScrollSpeed(950f, 990f, 1000f, 100f, 20f, 8f) > 0f)
    }

    @Test
    fun aPinnedHeaderHidesTheRowUnderIt() {
        val header = "header-today"
        val targetOf = { key: Any -> if (key == header) null else RowTarget.Message(key as Long) }
        // Row 1 scrolled half under the pinned header (offset -30, 80 tall); the header is at 0, 40 tall.
        val items = listOf(LaidOutItem(1L, -30, 80), LaidOutItem(header, 0, 40), LaidOutItem(2L, 50, 80))
        assertEquals(null, targetAtY(items, 20f, targetOf))
        // Below the header, row 1 still shows and is picked; further down, row 2.
        assertEquals(RowTarget.Message(1), targetAtY(items, 45f, targetOf))
        assertEquals(RowTarget.Message(2), targetAtY(items, 60f, targetOf))
        assertEquals(null, targetAtY(items, 500f, targetOf))
    }

    @Test
    fun theListScrollsFasterNearerAnEdge() {
        val height = 1000f
        val edge = 100f
        val max = 20f
        assertEquals(0f, edgeScrollSpeed(500f, height, edge, max), 0f)
        assertEquals(-20f, edgeScrollSpeed(0f, height, edge, max), 0.001f)
        assertEquals(-10f, edgeScrollSpeed(50f, height, edge, max), 0.001f)
        assertEquals(10f, edgeScrollSpeed(950f, height, edge, max), 0.001f)
        assertEquals(20f, edgeScrollSpeed(1000f, height, edge, max), 0.001f)
        // Past the list's edge: no faster than the top speed.
        assertEquals(20f, edgeScrollSpeed(1200f, height, edge, max), 0.001f)
        assertEquals(0f, edgeScrollSpeed(10f, 0f, edge, max), 0f)
    }
}
