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
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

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

    /** Accounts queued in order, a send per account returning its remaining count, and the sends made. */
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
                send = {
                    sent += it
                    onSend(it)
                },
            )
    }

    @Test
    fun anAccountQueuedDuringTheRunIsSentInTheSameRun() =
        runBlocking {
            val fake = Fake(listOf(1L))
            fake.onSend = { account ->
                if (account == 1L) fake.queued = listOf(1L, 2L)
                0u
            }
            assertEquals(success, fake.run())
            assertEquals(listOf(1L, 2L), fake.sent)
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

    @Test
    fun anAccountRemovedBetweenPassesIsNotSent() =
        runBlocking {
            val fake = Fake(listOf(1L))
            fake.onSend = {
                fake.queued = listOf(2L)
                0u
            }
            assertEquals(success, fake.run())
            assertEquals(listOf(1L, 2L), fake.sent)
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
}
