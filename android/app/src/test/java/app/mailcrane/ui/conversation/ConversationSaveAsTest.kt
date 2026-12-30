package app.mailcrane.ui.conversation

import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * #1871 review: the conversation's picker finds a card's Save as while the card is composed, waits for the card of
 * a decrypted part composed again after a restore, and gives up when it doesn't come back.
 */
class ConversationSaveAsTest {
    private val first: CardSave = { _, _ -> Job().apply { complete() } }
    private val second: CardSave = { _, _ -> Job().apply { complete() } }

    @Test
    fun aRegisteredCardIsFoundByItsMessage() {
        val savers = CardSavers()
        savers.register(1L, first)
        savers.register(2L, second)
        assertTrue(savers.now(1L) === first)
        assertTrue(savers.now(2L) === second)
        assertNull(savers.now(3L))
    }

    @Test
    fun theResultWaitsForACardComposedAgain() =
        runBlocking {
            val savers = CardSavers()
            val found = async { savers.await(1L, CARD_RETURN_WAIT_MS) }
            yield()
            savers.register(1L, first)
            assertTrue(found.await() === first)
        }

    @Test
    fun aCardThatNeverComesBackGivesNoSave() =
        runBlocking {
            assertNull(CardSavers().await(1L, 50))
        }

    @Test
    fun anOldCardLeavingKeepsTheNewOnesSave() {
        val savers = CardSavers()
        savers.register(1L, first)
        savers.register(1L, second)
        savers.unregister(1L, first)
        assertTrue(savers.now(1L) === second)
        savers.unregister(1L, second)
        assertNull(savers.now(1L))
    }
}
