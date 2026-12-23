package app.mailcrane.security

import app.mailcrane.settings.AppLockSettings
import app.mailcrane.settings.AppSettings
import app.mailcrane.settings.FakeAppSettings
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** #2716: the app lock while the settings file can't be read. */
@OptIn(ExperimentalCoroutinesApi::class)
class AppLockUnreadSettingsTest {
    private val fake = FakeAppSettings()

    /** What one read of the settings file gives: the defaults, not read, to start with. */
    private val fromFile =
        MutableStateFlow(AppLockSettings(read = false, enabled = false, timeoutSeconds = 60, allowScreenshots = false))
    private val settings =
        object : AppSettings by fake {
            override val appLockSettings = fromFile
        }

    private fun readWithLock(on: Boolean) {
        fromFile.value = fromFile.value.copy(read = true, enabled = on)
    }

    private lateinit var lock: AppLock

    @Before
    fun setUp() {
        // AppLock's own scope runs on the main thread; these tests drive follow() themselves.
        Dispatchers.setMain(StandardTestDispatcher())
        lock = AppLock(settings)
    }

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun theScreenStaysBlankWhileTheSettingsAreUnreadThenTheLockInTheFileLocks() =
        runTest {
            backgroundScope.launch { lock.follow() }
            runCurrent()
            // No mail and no prompt nobody asked for while the read is tried again.
            assertEquals(LockUi.LOADING, lock.ui.value)
            // The read works: the lock is on in the file.
            readWithLock(on = true)
            runCurrent()
            assertEquals(LockUi.LOCKED, lock.ui.value)
        }

    @Test
    fun afterTheGraceTheDefaultsApplyAndALockReadLaterStillLocks() =
        runTest {
            backgroundScope.launch { lock.follow() }
            advanceTimeBy(AppLock.UNREAD_GRACE_MS + 1)
            runCurrent()
            // The defaults: the lock off, so the app opens rather than stay blank for good.
            assertEquals(LockUi.UNLOCKED, lock.ui.value)
            // Still unread: no screenshots or recent-apps preview of the mail.
            assertTrue(lock.window.value.secure)
            // The first real read says the lock is on: a cold start, so it locks, not a toggle.
            readWithLock(on = true)
            runCurrent()
            assertEquals(LockUi.LOCKED, lock.ui.value)
        }

    @Test
    fun turningTheLockOnInARunningAppStillDoesNotLock() =
        runTest {
            readWithLock(on = false)
            backgroundScope.launch { lock.follow() }
            runCurrent()
            assertEquals(LockUi.UNLOCKED, lock.ui.value)
            // Read, lock off: screenshots are allowed again.
            assertFalse(lock.window.value.secure)
            readWithLock(on = true)
            runCurrent()
            assertEquals(LockUi.UNLOCKED, lock.ui.value)
        }
}
