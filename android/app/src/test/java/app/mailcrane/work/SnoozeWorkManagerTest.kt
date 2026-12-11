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
import androidx.work.Worker
import androidx.work.WorkerFactory
import androidx.work.WorkerParameters
import androidx.work.testing.SynchronousExecutor
import androidx.work.testing.WorkManagerTestInitHelper
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.util.UUID

/**
 * [snoozeWork] and [snoozeReplayWork] under a real WorkManager (#1470): the wake job's own schedule
 * replaces or cancels it while it runs, and WorkManager drops a cancelled worker's retry. These check
 * that the server move left over is still retried, by the replay job under its own name, and that the
 * next wake is still scheduled.
 *
 * The workers here are [SnoozeWorker]'s and [SnoozeReplayWorker]'s `doWork` with the fake core in
 * place of Hilt's: the same calls, the same scheduling functions and the same unique names.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class SnoozeWorkManagerTest {
    private val context: Context = ApplicationProvider.getApplicationContext()
    private val core = FakeSnoozes()
    private lateinit var work: WorkManager

    /** How many replays each replay request made, by request id, for those that made any (#1830). */
    private val replaysBy = mutableMapOf<UUID, Int>()

    private fun replays() = core.calls.count { it.startsWith("replay") }

    /** Runs the workers inline, on the fake core. */
    private inner class Factory : WorkerFactory() {
        override fun createWorker(
            appContext: Context,
            workerClassName: String,
            workerParameters: WorkerParameters,
        ): ListenableWorker? =
            when (workerClassName) {
                SnoozeWorker::class.java.name ->
                    object : Worker(appContext, workerParameters) {
                        override fun doWork(): Result =
                            runBlocking {
                                snoozeWork(
                                    core,
                                    { woken -> woken.map { it.noticeId } },
                                    { SnoozeWorker.scheduleAt(applicationContext, it) },
                                    replayLater = { SnoozeReplayWorker.enqueue(applicationContext) },
                                )
                            }
                    }
                SnoozeReplayWorker::class.java.name ->
                    object : Worker(appContext, workerParameters) {
                        override fun doWork(): Result {
                            val before = replays()
                            val result =
                                runBlocking {
                                    snoozeReplayWork(
                                        core,
                                        runAttemptCount,
                                        SnoozeReplayWorker.requestGeneration(inputData),
                                    ) { SnoozeReplayWorker.latestGeneration(applicationContext) }
                                }
                            val made = replays() - before
                            if (made > 0) replaysBy[id] = (replaysBy[id] ?: 0) + made
                            return result
                        }
                    }
                else -> null
            }
    }

    @Before
    fun setUp() {
        val config =
            Configuration
                .Builder()
                .setExecutor(SynchronousExecutor())
                .setWorkerFactory(Factory())
                .build()
        WorkManagerTestInitHelper.initializeTestWorkManager(context, config)
        work = WorkManager.getInstance(context)
    }

    private fun infos(name: String): List<WorkInfo> = work.getWorkInfosForUniqueWork(name).get()

    private val driver get() = WorkManagerTestInitHelper.getTestDriver(context)!!

    /** Schedules the wake job as the app does, then lets its delay pass, so it runs now. */
    private fun runWakeJob(): UUID {
        SnoozeWorker.scheduleAt(context, System.currentTimeMillis() / 1_000 + 60)
        val id = infos(WAKE).single().id
        driver.setInitialDelayMet(id)
        return id
    }

    /** Account 1's first [left] replays leave an action; the ones after it get through. */
    private fun failFirstReplays(left: Int) {
        var replays = 0
        core.serverWork = listOf(1L)
        core.leftFor = {
            replays++
            if (replays <= left) 1u else 0u
        }
    }

    @Test
    fun aFailedMoveBackIsRetriedByTheReplayJobAndTheNextWakeIsStillScheduled() {
        core.next = System.currentTimeMillis() / 1_000 + 3_600
        // The wake's own replay and the replay job's first run fail; its retry gets through.
        failFirstReplays(2)
        val wake = runWakeJob()

        // The next wake replaced this job: a new request under the same name, waiting for its time.
        val next = infos(WAKE).single()
        assertNotEquals(wake, next.id)
        assertEquals(WorkInfo.State.ENQUEUED, next.state)
        // The move back waits for the network under its own name.
        val replay = infos(REPLAY).single()
        assertEquals(WorkInfo.State.ENQUEUED, replay.state)
        assertEquals(listOf("replay 1"), core.calls.filter { it.startsWith("replay") })

        driver.setAllConstraintsMet(replay.id)
        // Its first run failed and asked for a retry: it waits again, backed off and for the network.
        val retried = infos(REPLAY).single()
        assertEquals(WorkInfo.State.ENQUEUED, retried.state)
        assertEquals(1, retried.runAttemptCount)
        // TestScheduler forgets met constraints once a run starts, so the retry needs them met again.
        driver.setAllConstraintsMet(replay.id)
        val done = infos(REPLAY).single()
        assertEquals(WorkInfo.State.SUCCEEDED, done.state)
        assertEquals(listOf("replay 1", "replay 1", "replay 1"), core.calls.filter { it.startsWith("replay") })
        // The retry left the next wake alone.
        assertEquals(next.id, infos(WAKE).single().id)
        assertEquals(WorkInfo.State.ENQUEUED, infos(WAKE).single().state)
    }

    @Test
    fun aFailedMoveBackIsRetriedWhenNoWakeIsLeftToSchedule() {
        // The last snooze: the schedule cancels the wake job while it runs.
        core.next = null
        failFirstReplays(1)
        runWakeJob()

        // No wake is left waiting (the cancelled job itself may show as cancelled or as finished).
        val wakes = infos(WAKE).map { it.state }
        assertTrue("wake jobs $wakes", wakes.none { it == WorkInfo.State.ENQUEUED || it == WorkInfo.State.BLOCKED })
        val replay = infos(REPLAY).single()
        assertEquals(WorkInfo.State.ENQUEUED, replay.state)
        driver.setAllConstraintsMet(replay.id)
        assertEquals(WorkInfo.State.SUCCEEDED, infos(REPLAY).single().state)
        assertEquals(listOf("replay 1", "replay 1"), core.calls.filter { it.startsWith("replay") })
    }

    @Test
    fun aMoveBackThatGetsThroughStartsNoReplayJob() {
        core.next = System.currentTimeMillis() / 1_000 + 3_600
        failFirstReplays(0)
        runWakeJob()

        assertEquals(WorkInfo.State.ENQUEUED, infos(WAKE).single().state)
        assertEquals(emptyList<WorkInfo>(), infos(REPLAY))
    }

    /** Meets the network for the replay request that can run now (the first not yet finished). */
    private fun runReplay(): WorkInfo {
        val next =
            infos(REPLAY).firstOrNull { it.state == WorkInfo.State.ENQUEUED }
                ?: throw AssertionError("no replay request is waiting")
        driver.setAllConstraintsMet(next.id)
        return infos(REPLAY).single { it.id == next.id }
    }

    @Test
    fun aWakeAfterTheRunningReplaysLastReadIsStillReplayed() {
        // #1809 review: account 2's wake fails its move back after the running job's last read of the
        // account list, and asks for the job. KEEP dropped that request, as the running job counted.
        core.serverWork = listOf(1L)
        core.afterRead = { read ->
            if (read == 2) {
                core.serverWork = listOf(2L)
                SnoozeReplayWorker.enqueue(context)
            }
        }
        SnoozeReplayWorker.enqueue(context)
        assertEquals(WorkInfo.State.SUCCEEDED, runReplay().state)
        assertEquals(listOf("replay 1"), core.calls.filter { it.startsWith("replay") })

        // The wake's own request, appended, replays account 2.
        assertEquals(WorkInfo.State.SUCCEEDED, runReplay().state)
        assertEquals(listOf("replay 1", "replay 2"), core.calls.filter { it.startsWith("replay") })
    }

    @Test
    fun aNewWakeGetsAttemptsOfItsOwnWhileASpentRequestWaits() {
        // #1809 review: account 1 can't sync (signed out), so its request has spent all but one run
        // when account 2's move back fails. Under KEEP account 2 had that one run left, then nothing.
        core.serverWork = listOf(1L)
        core.leftFor = { 1u }
        SnoozeReplayWorker.enqueue(context)
        repeat(SNOOZE_REPLAY_ATTEMPTS - 1) { runReplay() }
        val spent = infos(REPLAY).single()
        assertEquals(WorkInfo.State.ENQUEUED, spent.state)
        assertEquals(SNOOZE_REPLAY_ATTEMPTS - 1, spent.runAttemptCount)

        core.serverWork = listOf(1L, 2L)
        SnoozeReplayWorker.enqueue(context)
        // The spent request's last run ends, the newer one being queued behind it (#1830)...
        assertEquals(WorkInfo.State.SUCCEEDED, runReplay().state)
        // ...and the new one starts its count from 0, so it retries instead of giving up after one run.
        val fresh = runReplay()
        assertNotEquals(spent.id, fresh.id)
        assertEquals(WorkInfo.State.ENQUEUED, fresh.state)
        assertEquals(1, fresh.runAttemptCount)
    }

    @Test
    fun manyOfflineWakesLeaveOneRequestReplaying() {
        // #1830: four wakes while offline append four requests, each with runs of its own. The account
        // never gets through, so each used to spend all its runs: 4 x 8.
        core.serverWork = listOf(1L)
        core.leftFor = { 1u }
        repeat(4) { SnoozeReplayWorker.enqueue(context) }
        val chain = infos(REPLAY)
        assertEquals(4, chain.size)
        assertEquals(1, chain.count { it.state == WorkInfo.State.ENQUEUED })
        assertEquals(3, chain.count { it.state == WorkInfo.State.BLOCKED })

        // The network comes back: run the chain until nothing waits.
        var runs = 0
        while (infos(REPLAY).any { it.state == WorkInfo.State.ENQUEUED }) {
            runReplay()
            runs++
            assertTrue("runs $runs", runs <= 3 + SNOOZE_REPLAY_ATTEMPTS)
        }
        val done = infos(REPLAY)
        assertTrue("states ${done.map { it.state }}", done.all { it.state == WorkInfo.State.SUCCEEDED })
        // One request replayed, the newest, with its own runs; the three before it ended at once.
        assertEquals(1, replaysBy.size)
        assertEquals(SNOOZE_REPLAY_ATTEMPTS * 1, replaysBy.values.single())
        assertEquals(SNOOZE_REPLAY_ATTEMPTS, replays())
        assertEquals(3 + SNOOZE_REPLAY_ATTEMPTS, runs)
    }

    @Test
    fun aRequestFromAnOlderBuildWithNoGenerationRunsAsBefore() {
        // Generations given out since, then a request enqueued without one, as an older build did.
        repeat(3) { SnoozeReplayWorker.enqueue(context) }
        work.cancelUniqueWork(REPLAY).result.get()
        assertEquals(3L, SnoozeReplayWorker.latestGeneration(context))
        core.serverWork = listOf(1L)
        val old =
            OneTimeWorkRequestBuilder<SnoozeReplayWorker>()
                .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
                .build()
        work.enqueueUniqueWork(REPLAY, ExistingWorkPolicy.APPEND_OR_REPLACE, old).result.get()
        assertEquals(WorkInfo.State.SUCCEEDED, runReplay().state)
        assertEquals(listOf("replay 1"), core.calls.filter { it.startsWith("replay") })
    }

    private companion object {
        const val WAKE = "snooze-wake"
        const val REPLAY = "snooze-replay"
    }
}
