package app.mailcrane.work

import android.app.Application
import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.work.Configuration
import androidx.work.WorkInfo
import androidx.work.WorkManager
import androidx.work.Worker
import androidx.work.WorkerFactory
import androidx.work.WorkerParameters
import androidx.work.testing.SynchronousExecutor
import androidx.work.testing.WorkManagerTestInitHelper
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * [SnoozeWorker.scheduleAt] under a test WorkManager (#1874 review): each schedule replaces the waiting job, and
 * the operation it returns completes once WorkManager has applied it.
 *
 * Jobs run a no-op [Worker], not [SnoozeWorker] (#1926): a zero-delay job would otherwise start the real worker,
 * whose body runs on `Dispatchers.IO` beside the test thread, so it could finish before or after the test read
 * the pending jobs, or outlive the test and touch the next one's WorkManager. Only the scheduling is under test.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class SnoozeScheduleTest {
    private val context: Context = ApplicationProvider.getApplicationContext()

    private class NoOp(
        context: Context,
        params: WorkerParameters,
    ) : Worker(context, params) {
        override fun doWork() = Result.success()
    }

    @Before
    fun setUp() {
        val factory =
            object : WorkerFactory() {
                override fun createWorker(
                    appContext: Context,
                    workerClassName: String,
                    workerParameters: WorkerParameters,
                ) = NoOp(appContext, workerParameters)
            }
        val config =
            Configuration
                .Builder()
                .setExecutor(SynchronousExecutor())
                .setWorkerFactory(factory)
                .build()
        WorkManagerTestInitHelper.initializeTestWorkManager(context, config)
    }

    private fun jobs(): List<WorkInfo> =
        WorkManager
            .getInstance(context)
            .getWorkInfosForUniqueWork("snooze-wake")
            .get()

    private fun pending(): List<WorkInfo> = jobs().filterNot { it.state.isFinished }

    private fun now() = System.currentTimeMillis() / 1_000

    /**
     * Checks that [waiting] was replaced: REPLACE cancels it (WorkManager may delete it outright), and a different
     * job, in any state, now holds the name.
     */
    private fun assertReplaced(waiting: WorkInfo) {
        val state =
            WorkManager
                .getInstance(context)
                .getWorkInfoById(waiting.id)
                .get()
                ?.state
        assertTrue("old job $state", state == null || state == WorkInfo.State.CANCELLED)
        assertTrue(jobs().any { it.id != waiting.id && it.state != WorkInfo.State.CANCELLED })
    }

    @Test
    fun aNewWakeReplacesTheWaitingJobOnceApplied() {
        SnoozeWorker.scheduleAt(context, now() + 3_600).result.get()
        val waiting = pending().single()
        SnoozeWorker.scheduleAt(context, now() + 7_200).result.get()
        assertReplaced(waiting)
        assertNotEquals(waiting.id, pending().single().id)
    }

    // `scheduleAt` has no same-time branch today; this guards a "skip if unchanged" shortcut, which would leave
    // a job whose delay was counted from an older clock reading (#1926 spec, tricky inputs).
    @Test
    fun aWakeAtTheSameTimeStillReplacesTheWaitingJob() {
        val at = now() + 3_600
        SnoozeWorker.scheduleAt(context, at).result.get()
        val waiting = pending().single()
        SnoozeWorker.scheduleAt(context, at).result.get()
        assertReplaced(waiting)
        assertNotEquals(waiting.id, pending().single().id)
    }

    // A wake in the past has no delay: its replacement may already have run, so its state isn't checked, only
    // that it exists.
    @Test
    fun aWakeInThePastStillReplacesTheWaitingJob() {
        SnoozeWorker.scheduleAt(context, now() + 3_600).result.get()
        val waiting = pending().single()
        SnoozeWorker.scheduleAt(context, now() - 5).result.get()
        assertReplaced(waiting)
    }

    @Test
    fun noWakeLeftCancelsTheWaitingJob() {
        SnoozeWorker.scheduleAt(context, now() + 3_600).result.get()
        SnoozeWorker.scheduleAt(context, null).result.get()
        assertEquals(emptyList<WorkInfo>(), pending())
    }
}
