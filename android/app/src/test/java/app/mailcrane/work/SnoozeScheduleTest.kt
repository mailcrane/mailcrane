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
 * [SnoozeWorker.scheduleAt] under a test WorkManager (#1874 review): a schedule from outside the job for a wake
 * time already due keeps the job that waits or runs, as WorkManager may have started the app for it.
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
    fun aDueWakeFromOutsideKeepsTheWaitingJob() {
        SnoozeWorker.scheduleAt(context, now() + 3_600)
        val waiting = pending().single()
        SnoozeWorker.scheduleAt(context, now() - 5, spareDue = true)
        assertEquals(listOf(waiting.id), pending().map { it.id })
    }

    @Test
    fun aLaterWakeStillReplacesTheWaitingJob() {
        SnoozeWorker.scheduleAt(context, now() + 3_600)
        val waiting = pending().single()
        SnoozeWorker.scheduleAt(context, now() + 7_200, spareDue = true)
        assertNotEquals(waiting.id, pending().single().id)
    }
}
