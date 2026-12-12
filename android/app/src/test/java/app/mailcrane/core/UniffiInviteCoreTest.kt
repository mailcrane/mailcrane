package app.mailcrane.core

import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test

/** #2039 self-review: [UniffiInviteCore]'s own catches, with its FFI calls and outbox wake faked. */
class UniffiInviteCoreTest {
    @Test
    fun aQueuedReplyIsReturnedEvenWhenWakingTheOutboxFails() =
        runTest {
            val core =
                UniffiInviteCore(
                    dbPath = "db",
                    io = StandardTestDispatcher(testScheduler),
                    queueReply = { _, _, _, _, _ -> 901L },
                    wake = { _, _ -> throw IllegalStateException("WorkManager is not initialized") },
                )
            assertEquals(901L, core.reply(7, 42, InviteAnswer.ACCEPTED, "Accepted: Team sync", 10))
        }

    @Test
    fun anUndoThatThrowsIsFailedNotACrash() =
        runTest {
            val core =
                UniffiInviteCore(
                    dbPath = "db",
                    io = StandardTestDispatcher(testScheduler),
                    takeBack = { _, _ -> throw IllegalStateException("uniffi internal") },
                )
            assertEquals(InviteUndoOutcome.FAILED, core.undo(901))
        }
}
