package app.mailcrane.notify

import app.mailcrane.core.MessageAction
import app.mailcrane.core.NewMailNotification
import app.mailcrane.core.NotificationsCore
import app.mailcrane.settings.FakeAppSettings
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test

private fun mail(id: Long) =
    NewMailNotification(
        messageId = id,
        accountId = 1,
        accountEmail = "me@example.org",
        sender = "Carol",
        subject = "Lunch?",
        receivedAt = 1_000,
    )

/** Like the core (#1350): mail is returned on every take until it is acknowledged. */
private class FakeNotifications : NotificationsCore {
    var pending = listOf(mail(7))
    val acks = mutableListOf<List<Long>>()

    /** When set, [takeNewMail] waits for it, so a test can cancel the caller mid-take. */
    var gate: CompletableDeferred<Unit>? = null

    override suspend fun takeNewMail(): List<NewMailNotification> {
        gate?.await()
        return pending
    }

    override suspend fun backgroundSync(deadlineSeconds: Int) = takeNewMail()

    override suspend fun ackNewMail(messageIds: List<Long>) {
        acks += messageIds
        pending = pending.filterNot { it.messageId in messageIds }
    }

    override suspend fun applyAction(
        messageId: Long,
        action: MessageAction,
    ) = Unit
}

@OptIn(ExperimentalCoroutinesApi::class)
class NewMailCheckerTest {
    private val core = FakeNotifications()
    private val settings = FakeAppSettings()
    private val posts = mutableListOf<List<Long>>()
    private var foreground = false

    /** When set, the foreground check waits for it, as `show`'s main-thread hop can. */
    private var foregroundGate: CompletableDeferred<Unit>? = null

    private val checker =
        NewMailChecker(
            events = emptyFlow(),
            core = core,
            settings = settings,
            post = { mail, _ -> posts += mail.map { it.messageId } },
            inForeground = {
                foregroundGate?.await()
                foreground
            },
        )

    @Test
    fun aTakeCancelledMidCallIsNotAcknowledgedAndTheNextCheckPostsIt() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            core.gate = gate
            val job = launch { checker.checkStored() }
            runCurrent()
            job.cancel()
            gate.complete(Unit)
            advanceUntilIdle()
            assertEquals(emptyList<List<Long>>(), core.acks)
            assertEquals(emptyList<List<Long>>(), posts)

            core.gate = null
            checker.checkStored()
            assertEquals(listOf(listOf(7L)), posts)
            assertEquals(listOf(listOf(7L)), core.acks)
            // Acknowledged: the next check has nothing.
            checker.checkStored()
            assertEquals(1, posts.size)
        }

    @Test
    fun aShowCancelledBeforePostingIsNotAcknowledgedAndTheNextCheckPostsIt() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            foregroundGate = gate
            val job = launch { checker.checkStored() }
            runCurrent()
            job.cancel()
            gate.complete(Unit)
            advanceUntilIdle()
            assertEquals(emptyList<List<Long>>(), core.acks)
            assertEquals(emptyList<List<Long>>(), posts)

            foregroundGate = null
            checker.checkStored()
            assertEquals(listOf(listOf(7L)), posts)
            assertEquals(listOf(listOf(7L)), core.acks)
        }

    @Test
    fun mailSeenInTheAppIsAcknowledgedWithoutPosting() =
        runTest {
            foreground = true
            checker.checkStored()
            assertEquals(emptyList<List<Long>>(), posts)
            assertEquals(listOf(listOf(7L)), core.acks)
            // Never notified later, once the app is in the background.
            foreground = false
            checker.checkStored()
            assertEquals(emptyList<List<Long>>(), posts)
        }

    @Test
    fun withNotificationsOffMailIsAcknowledgedWithoutPosting() =
        runTest {
            settings.setNotificationsEnabled(false)
            checker.checkStored()
            assertEquals(emptyList<List<Long>>(), posts)
            assertEquals(listOf(listOf(7L)), core.acks)
        }

    @Test
    fun theWorkersSyncIsPostedAndAcknowledgedThroughTakeAndShow() =
        runTest {
            checker.takeAndShow { core.backgroundSync(60) }
            assertEquals(listOf(listOf(7L)), posts)
            assertEquals(listOf(listOf(7L)), core.acks)
        }

    @Test
    fun aWorkersTakeAndAStoredCheckAtOnceDoNotPostTheSameMailTwice() =
        runTest {
            // The worker's take waits mid-call; a stored check starts meanwhile.
            val gate = CompletableDeferred<Unit>()
            core.gate = gate
            val worker = launch { checker.takeAndShow { core.backgroundSync(60) } }
            runCurrent()
            core.gate = null
            val stored = launch { checker.checkStored() }
            runCurrent()
            gate.complete(Unit)
            advanceUntilIdle()
            worker.join()
            stored.join()
            assertEquals(listOf(listOf(7L)), posts)
            assertEquals(listOf(listOf(7L)), core.acks)
        }

    @Test
    fun nothingNewIsNeitherPostedNorAcknowledged() =
        runTest {
            core.pending = emptyList()
            checker.checkStored()
            assertEquals(emptyList<List<Long>>(), posts)
            assertEquals(emptyList<List<Long>>(), core.acks)
        }
}
