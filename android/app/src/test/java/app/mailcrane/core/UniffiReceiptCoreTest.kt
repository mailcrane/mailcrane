package app.mailcrane.core

import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** #264: [UniffiReceiptCore] queues through the core and wakes the outbox, with its FFI calls faked. */
class UniffiReceiptCoreTest {
    @Test
    fun sendQueuesTheReceiptAndWakesTheAccountsOutbox() =
        runTest {
            val calls = mutableListOf<String>()
            val core =
                UniffiReceiptCore(
                    dbPath = "db",
                    io = StandardTestDispatcher(testScheduler),
                    queue = { db, id -> calls += "queue $db $id" },
                    wake = { calls += "wake $it" },
                )
            core.send(accountId = 7, messageId = 42)
            assertEquals(listOf("queue db 42", "wake 7"), calls)
        }

    @Test
    fun aQueuedReceiptIsNotARefusalWhenWakingTheOutboxFails() =
        runTest {
            val core =
                UniffiReceiptCore(
                    dbPath = "db",
                    io = StandardTestDispatcher(testScheduler),
                    queue = { _, _ -> },
                    wake = { throw IllegalStateException("WorkManager is not initialized") },
                )
            // Returns: the outbox sends it on its next run.
            core.send(accountId = 7, messageId = 42)
        }

    @Test
    fun aRefusedSendWakesNothing() =
        runTest {
            val woken = mutableListOf<Long>()
            val core =
                UniffiReceiptCore(
                    dbPath = "db",
                    io = StandardTestDispatcher(testScheduler),
                    queue = { _, _ -> throw ReceiptFailure.NotAsked() },
                    wake = { woken += it },
                )
            val thrown =
                try {
                    core.send(7, 42)
                    null
                } catch (e: ReceiptFailure) {
                    e
                }
            assertTrue(thrown is ReceiptFailure.NotAsked)
            assertEquals(emptyList<Long>(), woken)
        }

    @Test
    fun dontSendWakesNothing() =
        runTest {
            val calls = mutableListOf<String>()
            val core =
                UniffiReceiptCore(
                    dbPath = "db",
                    io = StandardTestDispatcher(testScheduler),
                    turnDown = { db, id -> calls += "decline $db $id" },
                    wake = { calls += "wake $it" },
                )
            core.decline(42)
            assertEquals(listOf("decline db 42"), calls)
        }
}
