package app.mailcrane.settings

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.preferencesOf
import app.mailcrane.notify.NotificationGate
import app.mailcrane.notify.notificationGate
import app.mailcrane.security.AppLock
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test
import java.io.IOException

/**
 * #2716: while the settings file was never read, what's shown outside the app hides content (fails
 * closed), so a notification or the widget never shows a sender on a read that failed. The settings
 * themselves keep their defaults, so Settings never shows a choice the user didn't make.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class SettingsFailClosedTest {
    @Test
    fun aFailedReadHidesContentInNotifications() =
        runTest {
            val settings = DataStoreAppSettings(UnreadableDataStore(preferencesOf()))
            assertEquals(NotificationGate(enabled = true, hideContent = true), settings.notificationGate())
        }

    @Test
    fun contentIsHiddenUntilARealReadThenAsTheFileSays() =
        runTest {
            val file = UnreadableDataStore(preferencesOf())
            val settings = DataStoreAppSettings(file)
            val hidden = mutableListOf<Boolean>()
            val read = mutableListOf<Boolean>()
            backgroundScope.launch { settings.contentHidden.collect { hidden += it } }
            backgroundScope.launch { settings.appLockSettings.collect { read += it.read } }
            runCurrent()
            assertEquals(listOf(true), hidden)
            assertEquals(listOf(false), read)
            file.heal()
            advanceTimeBy(retryDelayMs(0) + 1)
            runCurrent()
            // Hiding and the lock off in the file: shown once it was read.
            assertEquals(false, hidden.last())
            assertEquals(listOf(false, true), read)
        }

    @Test
    fun aLockThatIsOnLocksWithinSecondsOfTheFileWorkingAgainAfterTheGrace() =
        runTest {
            // #2741: unreadable for 12 s, so the app lock's 10 s grace is over and it opened on the defaults. The
            // next read must come within seconds, not at the next backoff read (15 s, then 31 s and more).
            val file = UnreadableDataStore(preferencesOf(booleanPreferencesKey("app_lock_enabled") to true))
            val settings = DataStoreAppSettings(file)
            val read = mutableListOf<Pair<Boolean, Boolean>>()
            backgroundScope.launch { settings.appLockSettings.collect { read += it.read to it.enabled } }
            advanceTimeBy(AppLock.UNREAD_GRACE_MS + 2_000)
            runCurrent()
            assertEquals(listOf(false to false), read)
            file.heal()
            advanceTimeBy(UNREAD_RETRY_MS + 500)
            runCurrent()
            // Read, with the lock on: AppLock takes a first read as a cold start and locks (AppLockUnreadSettingsTest).
            assertEquals(listOf(false to false, true to true), read)
        }

    @Test
    fun aFileThatStaysBrokenIsReadLessOftenAfterTheFirstHalfMinute() {
        assertEquals(2_000L, unreadRetryDelayMs(0))
        assertEquals(2_000L, unreadRetryDelayMs(14))
        assertEquals(10_000L, unreadRetryDelayMs(15))
        assertEquals(10_000L, unreadRetryDelayMs(Long.MAX_VALUE))
    }

    @Test
    fun contentStaysHiddenWhenTheFileSaysHide() =
        runTest {
            val file =
                UnreadableDataStore(preferencesOf(booleanPreferencesKey("hide_content_outside_app") to true))
            val hidden = mutableListOf<Boolean>()
            backgroundScope.launch { DataStoreAppSettings(file).contentHidden.collect { hidden += it } }
            runCurrent()
            file.heal()
            advanceTimeBy(retryDelayMs(0) + 1)
            runCurrent()
            assertEquals(listOf(true), hidden.distinct())
        }

    @Test
    fun theSwitchesShowTheirDefaultsNotOnWhileUnread() =
        runTest {
            val settings = DataStoreAppSettings(UnreadableDataStore(preferencesOf()))
            val hide = mutableListOf<Boolean>()
            val lock = mutableListOf<Boolean>()
            val notify = mutableListOf<Boolean>()
            backgroundScope.launch { settings.hideContentOutsideApp.collect { hide += it } }
            backgroundScope.launch { settings.appLockEnabled.collect { lock += it } }
            backgroundScope.launch { settings.notificationsEnabled.collect { notify += it } }
            runCurrent()
            assertEquals(listOf(false), hide)
            assertEquals(listOf(false), lock)
            assertEquals(listOf(true), notify)
        }
}

/** A settings file whose reads throw until [heal], and work after that. */
private class UnreadableDataStore(
    initial: Preferences,
) : DataStore<Preferences> {
    private val state = MutableStateFlow(initial)
    private var failing = true

    fun heal() {
        failing = false
    }

    override val data: Flow<Preferences> =
        flow {
            if (failing) throw IOException("The settings file can't be read")
            state.collect { emit(it) }
        }

    override suspend fun updateData(transform: suspend (t: Preferences) -> Preferences): Preferences {
        val next = transform(state.value)
        state.value = next
        return next
    }
}
