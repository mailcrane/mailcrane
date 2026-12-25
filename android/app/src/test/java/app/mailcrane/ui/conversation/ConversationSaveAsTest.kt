package app.mailcrane.ui.conversation

import androidx.compose.runtime.snapshots.Snapshot
import kotlinx.coroutines.async
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import java.io.File

/**
 * #1871 review: a conversation's save-as result finds its card's file, has the core write a plain part with no
 * card, waits for the card of a decrypted part composed again after a restore, and gives up (so the snackbar says
 * "can't save") when that card doesn't come back.
 */
class ConversationSaveAsTest {
    private val written = File("part")
    private val fromCore = File("from-core")
    private val plainAsked = mutableListOf<Pair<Long, String>>()
    private val plain: suspend (Long, String) -> File? = { id, part ->
        plainAsked += id to part
        fromCore
    }

    @Test
    fun aTargetKeepsAPartIdWithASlash() {
        assertEquals(7L to "pgp/1.2", parseSaveTarget(saveTarget(7L, "pgp/1.2")))
        assertNull(parseSaveTarget("2"))
        assertNull(parseSaveTarget("x/2"))
    }

    @Test
    fun aRegisteredCardWritesItsOwnPart() =
        runBlocking {
            val cards = CardFiles()
            val asked = mutableListOf<Pair<Long, String>>()
            cards.register(1L) {
                asked += 1L to it
                null
            }
            cards.register(2L) {
                asked += 2L to it
                written
            }
            assertEquals(written, cards.file(saveTarget(2L, "3"), plain, waitMs = 1_000))
            assertEquals(listOf(2L to "3"), asked)
            assertEquals(emptyList<Pair<Long, String>>(), plainAsked)
        }

    @Test
    fun aPlainPartWithNoCardIsWrittenByTheCore() =
        runBlocking {
            val cards = CardFiles()
            cards.register(1L) { written }
            assertEquals(fromCore, cards.file(saveTarget(5L, "2"), plain, waitMs = 50))
            assertEquals(listOf(5L to "2"), plainAsked)
        }

    @Test
    fun theResultWaitsForACardComposedAgain() =
        runBlocking {
            val cards = CardFiles()
            val pending = async { cards.file(saveTarget(5L, "pgp/1.2"), plain, waitMs = 5_000) }
            yield()
            cards.register(5L) { written }
            Snapshot.sendApplyNotifications()
            assertEquals(written, pending.await())
            assertEquals(emptyList<Pair<Long, String>>(), plainAsked)
        }

    @Test
    fun aDecryptedPartWhoseCardNeverComesBackGivesNoFile() =
        runBlocking {
            val cards = CardFiles()
            cards.register(1L) { written }
            assertNull(cards.file(saveTarget(5L, "pgp/1.2"), plain, waitMs = 50))
            assertEquals(emptyList<Pair<Long, String>>(), plainAsked)
        }

    @Test
    fun anOldCardLeavingKeepsTheNewOnesFile() =
        runBlocking {
            val cards = CardFiles()
            val old: suspend (String) -> File? = { null }
            val new: suspend (String) -> File? = { written }
            cards.register(5L, old)
            cards.register(5L, new)
            cards.unregister(5L, old)
            assertEquals(written, cards.file(saveTarget(5L, "2"), plain, waitMs = 50))
        }
}
