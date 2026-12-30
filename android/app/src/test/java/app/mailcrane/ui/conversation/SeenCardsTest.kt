package app.mailcrane.ui.conversation

import app.mailcrane.ui.message.LaidOut
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** #2272: which cards on screen count as seen, by how far each is laid out ([seenCards]). */
class SeenCardsTest {
    // A viewport of 1,000 px; a card's header alone is 100.
    private fun seen(
        items: List<ListSpot>,
        laidOut: Map<Any, LaidOut>,
        previous: Set<Any> = emptySet(),
    ) = seenCards(items, laidOut, previous, 0, 1_000)

    private val headerOnlyAtTop = ListSpot(1L, 0, 100)
    private val shortBelow = ListSpot(2L, 100, 200)
    private val tallBelow = ListSpot(3L, 900, 2_000) // only its top peeks in
    private val cards = listOf(headerOnlyAtTop, shortBelow, tallBelow)

    @Test
    fun aTimedOutCardIsNotSeenButTheCardsBelowItAre() {
        assertEquals(setOf(2L), seen(cards, mapOf(1L to LaidOut.TIMED_OUT)))
    }

    @Test
    fun aPendingCardHoldsItselfAndTheCardsBelow() {
        assertEquals(emptySet<Any>(), seen(cards, mapOf(1L to LaidOut.PENDING)))
        // A card above it isn't held.
        val above = ListSpot(0L, 0, 100)
        val below = cards.map { it.copy(offset = it.offset + 100) }
        assertEquals(setOf(0L), seen(listOf(above) + below, mapOf(1L to LaidOut.PENDING)))
    }

    @Test
    fun aTimedOutCardIsSeenOnceItHasItsHeight() {
        assertEquals(setOf(1L, 2L), seen(cards, mapOf(1L to LaidOut.DONE)))
        // As a 3,000 px page partly laid out: taller than the viewport, half of it on screen.
        val tall = listOf(ListSpot(1L, 0, 3_000))
        assertEquals(setOf(1L), seen(tall, mapOf(1L to LaidOut.DONE)))
        assertEquals(emptySet<Any>(), seen(tall, mapOf(1L to LaidOut.TIMED_OUT)))
    }

    @Test
    fun aCardSeenBeforeStaysSeenThroughATimeOut() {
        assertEquals(setOf(1L, 2L), seen(cards, mapOf(1L to LaidOut.TIMED_OUT), previous = setOf(1L)))
        // Still only while it's on screen enough.
        val away = listOf(headerOnlyAtTop.copy(offset = -90), shortBelow.copy(offset = 10))
        assertEquals(setOf(2L), seen(away, mapOf(1L to LaidOut.TIMED_OUT), previous = setOf(1L)))
    }

    @Test
    fun twoTimedOutCardsNextToEachOther() {
        val laidOut = mapOf<Any, LaidOut>(1L to LaidOut.TIMED_OUT, 2L to LaidOut.TIMED_OUT)
        val third = ListSpot(3L, 300, 200)
        assertEquals(setOf(3L), seen(listOf(headerOnlyAtTop, shortBelow, third), laidOut))
    }

    @Test
    fun aCardThatNeverSaysCountsAsLaidOut() {
        assertEquals(setOf(1L, 2L), seen(cards, emptyMap()))
    }

    /** #2958 review: a card brought back is scrolled to the top while one above it may still grow and push it off. */
    @Test
    fun onlyACardStillLoadingAboveCanPushOneOff() {
        val keys = listOf<Any>(1L, 2L, 3L)
        assertTrue(loadingAbove(2L, keys, mapOf(1L to LaidOut.PENDING)))
        assertFalse(loadingAbove(2L, keys, mapOf(1L to LaidOut.DONE, 2L to LaidOut.PENDING, 3L to LaidOut.PENDING)))
        assertFalse(loadingAbove(1L, keys, mapOf(1L to LaidOut.PENDING)))
    }
}
