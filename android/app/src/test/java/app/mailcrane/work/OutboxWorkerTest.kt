package app.mailcrane.work

import android.app.Application
import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.work.Configuration
import androidx.work.Constraints
import androidx.work.ExistingWorkPolicy
import androidx.work.ListenableWorker
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkInfo
import androidx.work.WorkManager
import androidx.work.testing.SynchronousExecutor
import androidx.work.testing.WorkManagerTestInitHelper
import app.mailcrane.core.OutboxFailure
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.util.UUID

/**
 * [outboxWork] with fake reads and sends, and [OutboxWorker.scheduleNew] under a test WorkManager (#1829): mail
 * queued while a run is going is still sent by it, the run never ends in `success()` with mail left, and new mail
 * never inherits the back-off of an older request.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class OutboxWorkerTest {
    private val context: Context = ApplicationProvider.getApplicationContext()
    private val success = ListenableWorker.Result.success()
    private val retry = ListenableWorker.Result.retry()

    /**
     * The accounts with queued mail, in order, and the sends made. A send returns [onSend]'s count (after its
     * side effects), and an account whose send leaves nothing leaves the queue, as in the core.
     */
    private class Fake(
        var queued: List<Long>,
    ) {
        val sent = mutableListOf<Long>()
        var reads = 0
        var onSend: (Long) -> UInt = { 0u }

        suspend fun run() =
            outboxWork(
                accounts = {
                    reads++
                    queued
                },
                send = { account ->
                    sent += account
                    val before = queued
                    val left = onSend(account)
                    // Gone unless the send queued it again.
                    if (left == 0u && account in before) queued = queued - account
                    left
                },
            )
    }

    @Test
    fun anAccountQueuedDuringTheRunIsSentInTheSameRun() =
        runBlocking {
            val fake = Fake(listOf(1L))
            fake.onSend = { account ->
                if (account == 1L) fake.queued = fake.queued + 2L
                0u
            }
            assertEquals(success, fake.run())
            assertEquals(listOf(1L, 2L), fake.sent)
        }

    /** #1829 review: mail queued again for an account this run already sent is sent too, not left behind. */
    @Test
    fun anAccountQueuedAgainAfterItsSendIsSentAgain() =
        runBlocking {
            val fake = Fake(listOf(1L, 2L))
            var requeued = false
            fake.onSend = { account ->
                if (account == 2L && !requeued) {
                    requeued = true
                    fake.queued = fake.queued + 1L
                }
                0u
            }
            assertEquals(success, fake.run())
            assertEquals(listOf(1L, 2L, 1L), fake.sent)
            assertEquals(emptyList<Long>(), fake.queued)
        }

    @Test
    fun anAccountQueuedDuringTheLastPassIsLeftForTheRetry() =
        runBlocking {
            val fake = Fake(listOf(1L))
            // Each send queues one more account: passes 1, 2 and 3 send 1, 2 and 3; 4 appears during the last.
            fake.onSend = { account ->
                fake.queued = fake.queued + (account + 1)
                0u
            }
            assertEquals(retry, fake.run())
            assertEquals(listOf(1L, 2L, 3L), fake.sent)
        }

    @Test
    fun remainingCountsNeverWrapToSuccess() =
        runBlocking {
            val fake = Fake(listOf(1L, 2L))
            fake.onSend = { if (it == 1L) UInt.MAX_VALUE else 1u }
            assertEquals(retry, fake.run())
            // Each is sent once: mail left waits out its delay, for the retry.
            assertEquals(listOf(1L, 2L), fake.sent)
        }

    @Test
    fun aSendThatThrowsCountsAsLeft() =
        runBlocking {
            val fake = Fake(listOf(1L, 2L))
            fake.onSend = { if (it == 1L) throw SyncFailure.Failed(SyncErrorKind.NETWORK) else 0u }
            assertEquals(retry, fake.run())
            // The other account is still sent.
            assertEquals(listOf(1L, 2L), fake.sent)
        }

    @Test
    fun anUnreadableOutboxIsRetried() =
        runBlocking {
            val result = outboxWork(accounts = { throw OutboxFailure.Storage() }, send = { 0u })
            assertEquals(retry, result)
        }

    @Test
    fun nothingQueuedSucceedsAtOnceWithNoSend() =
        runBlocking {
            val fake = Fake(emptyList())
            assertEquals(success, fake.run())
            assertEquals(emptyList<Long>(), fake.sent)
            assertEquals(1, fake.reads)
        }

    @Before
    fun setUp() {
        val config = Configuration.Builder().setExecutor(SynchronousExecutor()).build()
        WorkManagerTestInitHelper.initializeTestWorkManager(context, config)
    }

    private fun infos(name: String): List<WorkInfo> =
        WorkManager
            .getInstance(context)
            .getWorkInfosForUniqueWork(name)
            .get()

    @Test
    fun newMailGetsAFreshRequestWhileTheOldOneWaitsOutItsBackOff() {
        // The old request: enqueued with its attempt count above 0, as after failed runs, waiting (the test
        // scheduler leaves the network constraint unmet, so nothing runs).
        val old =
            OneTimeWorkRequestBuilder<OutboxWorker>()
                .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
                .setInitialRunAttemptCount(3)
                .build()
        WorkManager
            .getInstance(context)
            .enqueueUniqueWork("outbox", ExistingWorkPolicy.KEEP, old)
            .result
            .get()
        assertEquals(3, infos("outbox").single().runAttemptCount)

        OutboxWorker.scheduleNew(context)
        val fresh = infos(OutboxWorker.NEW_NAME).single()
        assertEquals(0, fresh.runAttemptCount)
        assertEquals(WorkInfo.State.ENQUEUED, fresh.state)

        // A second one while that one waits enqueues nothing new.
        OutboxWorker.scheduleNew(context)
        assertEquals(listOf(fresh.id), infos(OutboxWorker.NEW_NAME).map { it.id })
    }

    /**
     * #1874 review: an `outbox-new` request that has itself failed (mail left: a message that keeps failing, or one
     * scheduled for later) waits out its back-off. New mail replaces it with a fresh request rather than waiting too.
     */
    @Test
    fun newMailReplacesAnOutboxNewRequestWaitingOutItsOwnBackOff() {
        val old =
            OneTimeWorkRequestBuilder<OutboxWorker>()
                .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
                .setInitialRunAttemptCount(2)
                .build()
        WorkManager
            .getInstance(context)
            .enqueueUniqueWork(OutboxWorker.NEW_NAME, ExistingWorkPolicy.KEEP, old)
            .result
            .get()

        OutboxWorker.scheduleNew(context)
        val waiting = infos(OutboxWorker.NEW_NAME).filterNot { it.state.isFinished }.single()
        assertNotEquals(old.id, waiting.id)
        assertEquals(0, waiting.runAttemptCount)
        assertEquals(WorkInfo.State.ENQUEUED, waiting.state)
    }

    /**
     * A running request, one still on its first attempt, or one due within the margin is kept: replacing a request
     * that runs, or may start before the replace lands, cancels a send.
     */
    @Test
    fun onlyARequestWaitingOutItsBackOffWellAheadIsReplaced() {
        val now = 1_000_000L
        val later = now + REPLACE_MARGIN_MS + 1
        val soon = now + REPLACE_MARGIN_MS

        fun info(
            state: WorkInfo.State,
            attempts: Int,
            next: Long = later,
        ) = WorkInfo(
            UUID.randomUUID(),
            state,
            emptySet(),
            runAttemptCount = attempts,
            nextScheduleTimeMillis = next,
        )
        assertEquals(ExistingWorkPolicy.KEEP, newRequestPolicy(emptyList(), now))
        assertEquals(ExistingWorkPolicy.KEEP, newRequestPolicy(listOf(info(WorkInfo.State.ENQUEUED, 0, now)), now))
        assertEquals(ExistingWorkPolicy.KEEP, newRequestPolicy(listOf(info(WorkInfo.State.RUNNING, 3)), now))
        assertEquals(ExistingWorkPolicy.REPLACE, newRequestPolicy(listOf(info(WorkInfo.State.ENQUEUED, 1)), now))
        assertEquals(ExistingWorkPolicy.KEEP, newRequestPolicy(listOf(info(WorkInfo.State.ENQUEUED, 1, soon)), now))
        assertEquals(
            ExistingWorkPolicy.KEEP,
            newRequestPolicy(listOf(info(WorkInfo.State.ENQUEUED, 1), info(WorkInfo.State.RUNNING, 0)), now),
        )
        // A finished request is no reason to replace: KEEP enqueues afresh anyway.
        assertEquals(ExistingWorkPolicy.KEEP, newRequestPolicy(listOf(info(WorkInfo.State.FAILED, 4)), now))
    }
}
