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
import app.mailcrane.core.OutboxStatus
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
        var copies: () -> List<Long> = { emptyList() }
        val saved = mutableListOf<Long>()
        var next: () -> Long? = { null }
        var ownAt: Long? = null
        var attempt = 0
        val woken = mutableListOf<Long>()

        suspend fun run() =
            outboxWork(
                accounts = {
                    reads++
                    queued
                },
                copyAccounts = { copies() },
                save = { saved += it },
                nextCopyAt = { next() },
                wakeAt = { woken += it },
                ownAt = ownAt,
                attempt = attempt,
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

    /**
     * #1974: a run with nothing left to send saves the Sent copies due now, once per account; the run at a held
     * message's time is there for them.
     */
    @Test
    fun aRunWithNothingQueuedSavesTheCopiesDueOnce() =
        runBlocking {
            val fake = Fake(emptyList()).apply { copies = { listOf(3L, 4L) } }
            assertEquals(success, fake.run())
            assertEquals(listOf(3L, 4L), fake.saved)
            assertEquals(emptyList<Long>(), fake.sent)
        }

    /**
     * #1974 review: a run with mail left (here one scheduled for later) still saves the copies due now, and still
     * retries for the mail; the copy never waits for that mail to go.
     */
    @Test
    fun aRunWithMailLeftStillSavesTheCopiesDue() =
        runBlocking {
            val fake = Fake(listOf(1L)).apply { copies = { listOf(1L, 2L) } }
            fake.onSend = { 1u }
            assertEquals(retry, fake.run())
            assertEquals(listOf(1L, 2L), fake.saved)
        }

    /**
     * #1974 review: after its saves the run wakes at the next copy due later (one whose save failed waits for its
     * retry), also when it found none due yet; with none later it enqueues nothing.
     */
    @Test
    fun aRunWakesAtTheNextCopyDueLater() =
        runBlocking {
            val fake = Fake(emptyList()).apply { next = { 500L } }
            assertEquals(success, fake.run())
            assertEquals(listOf(500L), fake.woken)
            fake.next = { null }
            assertEquals(success, fake.run())
            assertEquals(listOf(500L), fake.woken)
            fake.next = { throw OutboxFailure.Storage() }
            assertEquals(success, fake.run())
            assertEquals(listOf(500L), fake.woken)
        }

    /**
     * #1974 review: a run that came early (the clock moved back) finds its own copy still due later; it can't
     * enqueue its own time again while it runs, so it retries instead.
     */
    @Test
    fun aRunThatCameEarlyForItsCopyRetries() =
        runBlocking {
            val fake =
                Fake(emptyList()).apply {
                    next = { 500L }
                    ownAt = 500L
                }
            assertEquals(retry, fake.run())
            assertEquals(emptyList<Long>(), fake.woken)
        }

    /** #1974 review: after a save the next copy due later gets a run; none later, or a failed read, adds none. */
    @Test
    fun aSaveWakesForTheNextCopy() {
        val woken = mutableListOf<Long>()
        wakeForNextCopy({ 700L }) { woken += it }
        wakeForNextCopy({ null }) { woken += it }
        wakeForNextCopy({ throw OutboxFailure.Storage() }) { woken += it }
        assertEquals(listOf(700L), woken)
    }

    /**
     * #1974 review: a [OutboxWorker.scheduleCopyAt] run carries its time as a tag, for [outboxWork]'s `ownAt`, under
     * its own name; a scheduled message's run at the same second is a separate request with no such tag.
     */
    @Test
    fun aCopyWakeIsTaggedWithItsTimeApartFromAScheduledSend() {
        val at = 4_102_444_900L
        OutboxWorker.scheduleCopyAt(context, at)
        OutboxWorker.scheduleAt(context, at)
        assertEquals(true, infos("outbox-copy-at-$at").single().tags.contains("outbox-copy-at:$at"))
        assertEquals(false, infos("outbox-at-$at").single().tags.any { it.startsWith("outbox-copy-at:") })
    }

    /**
     * #1974 review: a copy wake whose save couldn't reach the server (replayActionsNow reports it to no one, and
     * nothing defers the copy) finds the copy still due, so it retries, up to [COPY_RUN_RETRIES] attempts.
     */
    @Test
    fun aCopyWakeWhoseSaveCantConnectRetriesForAWhile() =
        runBlocking {
            val fake =
                Fake(emptyList()).apply {
                    copies = { listOf(1L) }
                    ownAt = 500L
                }
            assertEquals(retry, fake.run())
            fake.attempt = COPY_RUN_RETRIES - 1
            assertEquals(retry, fake.run())
            fake.attempt = COPY_RUN_RETRIES
            assertEquals(success, fake.run())
            // A run not started for a copy leaves it to the next sync or send.
            val other = Fake(emptyList()).apply { copies = { listOf(1L) } }
            assertEquals(success, other.run())
        }

    /** #1974 review: a copy wake whose save saved (or deferred) the copy succeeds and wakes at the next one. */
    @Test
    fun aCopyWakeWhoseSaveWorkedSucceeds() =
        runBlocking {
            val fake = Fake(emptyList()).apply { ownAt = 500L }
            fake.copies = { if (fake.saved.isEmpty()) listOf(1L) else emptyList() }
            fake.next = { 800L }
            assertEquals(success, fake.run())
            assertEquals(listOf(1L), fake.saved)
            assertEquals(listOf(800L), fake.woken)
        }

    /**
     * #1974 review: a copy wake reports only its copy's result; mail still queued (here one scheduled for next week)
     * is sent but its retry is left to the outbox requests, so copy wakes never back off beside them.
     */
    @Test
    fun aCopyWakeLeavesQueuedMailToTheOutboxRequests() =
        runBlocking {
            val fake = Fake(listOf(1L)).apply { ownAt = 500L }
            fake.onSend = { 1u }
            assertEquals(success, fake.run())
            assertEquals(listOf(1L), fake.sent)
        }

    /** #1974: copies that can't be read, or a save that fails, leave them for the next sync; nothing is left to send. */
    @Test
    fun aFailedCopySaveStillSucceeds() =
        runBlocking {
            val unread = outboxWork({ emptyList() }, { 0u }, { throw OutboxFailure.Storage() }, {})
            assertEquals(success, unread)
            val tried = mutableListOf<Long>()
            val failed =
                outboxWork(
                    accounts = { emptyList() },
                    send = { 0u },
                    copyAccounts = { listOf(1L, 2L) },
                    save = {
                        tried += it
                        if (it == 1L) throw SyncFailure.Failed(SyncErrorKind.NETWORK)
                    },
                )
            assertEquals(success, failed)
            assertEquals(listOf(1L, 2L), tried)
        }

    /**
     * #1974: a pass whose status names a Sent copy due later enqueues one run at that time; the same time from the
     * next pass adds no second run, and a status with none enqueues nothing.
     */
    @Test
    fun aCopyDueLaterGetsOneRunAtItsTime() {
        val at = 4_102_444_800L
        val status = OutboxStatus(0u, 0u, null, at)
        repeat(2) { scheduleCopySave(status) { OutboxWorker.scheduleCopyAt(context, it) } }
        assertEquals(1, infos("outbox-copy-at-$at").size)
        var called = false
        scheduleCopySave(OutboxStatus(0u, 0u, null, null)) { called = true }
        scheduleCopySave(null) { called = true }
        assertEquals(false, called)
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
