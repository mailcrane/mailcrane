package app.mailcrane.work

import android.app.Application
import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.work.Configuration
import androidx.work.WorkInfo
import androidx.work.WorkManager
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
import java.util.UUID

/**
 * [SnoozeWorker.scheduleAt] under a test WorkManager (#1874 review): each schedule replaces the waiting job, and
 * the operation it returns completes once WorkManager has applied it.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class SnoozeScheduleTest {
    private val context: Context = ApplicationProvider.getApplicationContext()

    @Before
    fun setUp() {
        val config = Configuration.Builder().setExecutor(SynchronousExecutor()).build()
        WorkManagerTestInitHelper.initializeTestWorkManager(context, config)
    }

    private fun pending(): List<WorkInfo> =
        WorkManager
            .getInstance(context)
            .getWorkInfosForUniqueWork("snooze-wake")
            .get()
            .filterNot { it.state.isFinished }

    private fun now() = System.currentTimeMillis() / 1_000

    /** Whether job [id] was replaced: REPLACE cancels it, and WorkManager may delete it outright. */
    private fun replaced(id: UUID): Boolean =
        WorkManager
            .getInstance(context)
            .getWorkInfoById(id)
            .get()
            ?.state
            .let { it == null || it == WorkInfo.State.CANCELLED }

    // Each new wake is in the future, so the replacement waits out its delay and is still pending when read: a
    // wake in the past has no delay, and the synchronous executor may run it to completion first (#1926).
    @Test
    fun aNewWakeReplacesTheWaitingJobOnceApplied() {
        SnoozeWorker.scheduleAt(context, now() + 3_600).result.get()
        val waiting = pending().single()
        SnoozeWorker.scheduleAt(context, now() + 7_200).result.get()
        assertTrue(replaced(waiting.id))
        assertNotEquals(waiting.id, pending().single().id)
    }

    @Test
    fun aWakeAtTheSameTimeStillReplacesTheWaitingJob() {
        val at = now() + 3_600
        SnoozeWorker.scheduleAt(context, at).result.get()
        val waiting = pending().single()
        SnoozeWorker.scheduleAt(context, at).result.get()
        assertTrue(replaced(waiting.id))
        assertNotEquals(waiting.id, pending().single().id)
    }

    // A wake in the past may already have run when read, so only the replaced job is checked, by id.
    @Test
    fun aWakeInThePastStillReplacesTheWaitingJob() {
        SnoozeWorker.scheduleAt(context, now() + 3_600).result.get()
        val waiting = pending().single()
        SnoozeWorker.scheduleAt(context, now() - 5).result.get()
        assertTrue(replaced(waiting.id))
    }

    @Test
    fun noWakeLeftCancelsTheWaitingJob() {
        SnoozeWorker.scheduleAt(context, now() + 3_600).result.get()
        SnoozeWorker.scheduleAt(context, null).result.get()
        assertEquals(emptyList<WorkInfo>(), pending())
    }
}
