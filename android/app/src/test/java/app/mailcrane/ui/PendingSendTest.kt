package app.mailcrane.ui

import org.junit.Assert.assertEquals
import org.junit.Test

/** Undo send keeps its deadline, so a rotation doesn't restart the full wait (#656). */
class PendingSendTest {
    @Test
    fun aRotationShowsOnlyWhatIsLeftOfTheWait() {
        val sent = PendingSend(outboxId = 7, seconds = 10, sentAt = 1_000)
        assertEquals(10_000L, sent.timeLeft(now = 1_000))
        // Rotated 5 s after sending: 5 s left, not 10 again.
        assertEquals(5_000L, sent.timeLeft(now = 6_000))
        assertEquals(0L, sent.timeLeft(now = 11_000))
        assertEquals(0L, sent.timeLeft(now = 60_000))
    }
}
