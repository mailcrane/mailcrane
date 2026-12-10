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
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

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

    @Test
    fun aNewWakeReplacesTheWaitingJobOnceApplied() {
        SnoozeWorker.scheduleAt(context, now() + 3_600).result.get()
        val waiting = pending().single()
        SnoozeWorker.scheduleAt(context, now() - 5).result.get()
        assertNotEquals(waiting.id, pending().single().id)
    }

    @Test
    fun noWakeLeftCancelsTheWaitingJob() {
        SnoozeWorker.scheduleAt(context, now() + 3_600).result.get()
        SnoozeWorker.scheduleAt(context, null).result.get()
        assertEquals(emptyList<WorkInfo>(), pending())
    }
}
