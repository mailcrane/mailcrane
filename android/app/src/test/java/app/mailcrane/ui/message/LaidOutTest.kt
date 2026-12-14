package app.mailcrane.ui.message

import app.mailcrane.ui.message.LaidOut.DONE
import app.mailcrane.ui.message.LaidOut.PENDING
import app.mailcrane.ui.message.LaidOut.TIMED_OUT
import org.junit.Assert.assertEquals
import org.junit.Test

/** #2272: how a card's page and its open quote make the card's [LaidOut]. */
class LaidOutTest {
    @Test
    fun pendingIfEitherIsElseTimedOutIfEitherIs() {
        val table =
            mapOf(
                (DONE to DONE) to DONE,
                (DONE to TIMED_OUT) to TIMED_OUT,
                (TIMED_OUT to DONE) to TIMED_OUT,
                (TIMED_OUT to TIMED_OUT) to TIMED_OUT,
                (DONE to PENDING) to PENDING,
                (PENDING to DONE) to PENDING,
                (TIMED_OUT to PENDING) to PENDING,
                (PENDING to TIMED_OUT) to PENDING,
                (PENDING to PENDING) to PENDING,
            )
        for ((pair, want) in table) assertEquals("$pair", want, LaidOut.of(pair.first, pair.second))
    }

    @Test
    fun aClosedQuoteDoesNotCount() {
        val body = BodyLaidOut()
        assertEquals("nothing told yet", PENDING, body.now)
        body.page = DONE
        assertEquals(DONE, body.now)
        body.quote = TIMED_OUT
        assertEquals("the quote closed", DONE, body.now)
        body.quoteOpen = true
        assertEquals("the quote open, not drawn in time", TIMED_OUT, body.now)
        body.quote = PENDING
        assertEquals(PENDING, body.now)
        body.page = TIMED_OUT
        body.quote = DONE
        assertEquals(TIMED_OUT, body.now)
    }
}
