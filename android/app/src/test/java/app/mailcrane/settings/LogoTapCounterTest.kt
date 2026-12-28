package app.mailcrane.settings

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** The About logo's tap counting (#1060): 7 taps, each at most 500 ms after the one before. */
class LogoTapCounterTest {
    /** Taps at [times] (ms); the indexes of the taps that started the fold. */
    private fun starts(vararg times: Long): List<Int> {
        val counter = LogoTapCounter()
        return times
            .toList()
            .withIndex()
            .filter { counter.tap(it.value) }
            .map { it.index }
    }

    private fun every(
        gapMs: Long,
        count: Int,
        from: Long = 1_000L,
    ) = LongArray(count) { from + it * gapMs }

    @Test
    fun sevenQuickTapsStartIt() {
        assertEquals(listOf(6), starts(*every(100, 7)))
    }

    @Test
    fun sixTapsDoNot() {
        assertEquals(emptyList<Int>(), starts(*every(100, 6)))
    }

    @Test
    fun aGapOfExactlyHalfASecondStillCounts() {
        assertEquals(listOf(6), starts(*every(500, 7)))
    }

    @Test
    fun aLongerPauseStartsTheCountAgain() {
        // Three taps, a 501 ms pause, then four: seven in all, but only four in a row.
        val times = every(100, 3) + every(100, 4, from = 1_200L + 501L)
        assertEquals(emptyList<Int>(), starts(*times))
        // Three more quick taps finish the new run of seven.
        val more = times + every(100, 3, from = times.last() + 100)
        assertEquals(listOf(9), starts(*more))
    }

    @Test
    fun theCountStartsAgainAfterTheFold() {
        // Fourteen quick taps fold twice, at the 7th and the 14th; 13 fold once.
        assertEquals(listOf(6, 13), starts(*every(100, 14)))
        assertEquals(listOf(6), starts(*every(100, 13)))
    }

    @Test
    fun aClockGoingBackwardsStartsTheCountAgain() {
        val counter = LogoTapCounter()
        repeat(6) { assertFalse(counter.tap(10_000L + it * 100)) }
        assertFalse(counter.tap(5_000L))
        repeat(5) { assertFalse(counter.tap(5_100L + it * 100)) }
        assertTrue(counter.tap(5_600L))
    }

    @Test
    fun theFirstTapAtTimeZeroCounts() {
        assertEquals(listOf(6), starts(*every(100, 7, from = 0L)))
    }
}
