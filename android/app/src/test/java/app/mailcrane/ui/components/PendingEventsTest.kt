package app.mailcrane.ui.components

import app.mailcrane.ui.message.ActionRefusal
import app.mailcrane.ui.message.MessageEffect
import app.mailcrane.ui.message.OneClickOutcome
import kotlinx.coroutines.flow.take
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class PendingEventsTest {
    @Test
    fun eventsAreHeldOldestFirstUntilShown() {
        val events = PendingEvents<String>()
        events.post("a")
        events.post("b")
        assertEquals(listOf("a", "b"), events.items.value.map { it.value })
        events.shown(
            events.items.value
                .first()
                .id,
        )
        assertEquals(listOf("b"), events.items.value.map { it.value })
    }

    @Test
    fun anEqualEventPostedAgainIsKeptApart() {
        // Two "too late" notices are two notices: marking one shown leaves the other (#1149).
        val events = PendingEvents<Int>()
        events.post(1)
        events.post(1)
        val (first, second) = events.items.value
        assertTrue(first.id != second.id)
        events.shown(first.id)
        assertEquals(listOf(second), events.items.value)
    }

    @Test
    fun markingAnEventShownTwiceIsHarmless() {
        val events = PendingEvents<Int>()
        events.post(1)
        val id =
            events.items.value
                .single()
                .id
        events.shown(id)
        events.post(2)
        events.shown(id)
        assertEquals(listOf(2), events.items.value.map { it.value })
    }

    @Test
    fun theTestTakerReadsInOrderAndLeavesNothingHeld() =
        runTest {
            val events = PendingEvents<Int>()
            (1..3).forEach(events::post)
            assertEquals(listOf(1, 2, 3), events.taken().take(3).toList())
            assertTrue(events.items.value.isEmpty())
        }

    @Test
    fun onlySnackbarEffectsMayBeShownTwice() {
        // A snackbar cut short is shown again; anything that navigates or opens another app runs exactly once.
        assertFalse(MessageEffect.ActionRefused(ActionRefusal.WAKING).onlyOnce)
        assertFalse(MessageEffect.Unsubscribed(OneClickOutcome.Confirmed).onlyOnce)
        assertTrue(MessageEffect.Close.onlyOnce)
        assertTrue(MessageEffect.Left(1).onlyOnce)
        assertTrue(MessageEffect.OpenLink("https://example.com").onlyOnce)
        assertTrue(MessageEffect.OpenUnsubscribePage("https://example.com/u").onlyOnce)
    }

    @Test
    fun withCollapseEqualARepeatWaitingIsAddedOnce() {
        // Twenty failed syncs while the list is away are one snackbar (#1149 review).
        val events = PendingEvents<String>(collapseEqual = true)
        repeat(20) { events.post("No connection") }
        events.post("Sign in again")
        assertEquals(listOf("No connection", "Sign in again"), events.items.value.map { it.value })
        events.shown(
            events.items.value
                .first()
                .id,
        )
        events.post("No connection")
        assertEquals(
            "a repeat after the first was shown is a new notice",
            listOf("Sign in again", "No connection"),
            events.items.value.map { it.value },
        )
    }

    @Test
    fun dropForgetsOnlyTheMatchingEvents() {
        val events = PendingEvents<MessageEffect>()
        events.post(MessageEffect.ActionRefused(ActionRefusal.WAKING))
        events.post(MessageEffect.Close)
        events.drop { it.onlyOnce }
        assertEquals(listOf(MessageEffect.ActionRefused(ActionRefusal.WAKING)), events.items.value.map { it.value })
    }
}
