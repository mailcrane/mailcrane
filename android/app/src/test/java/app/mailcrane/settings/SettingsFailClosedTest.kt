package app.mailcrane.settings

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.preferencesOf
import app.mailcrane.notify.NotificationGate
import app.mailcrane.notify.notificationGate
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
 * #2716: while the settings file was never read, hiding and the app lock count as on (fail closed),
 * so a notification, the widget or the lock never come out open on a read that failed.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class SettingsFailClosedTest {
    @Test
    fun aFirstReadThatFailsHidesContentInNotifications() =
        runTest {
            val settings = DataStoreAppSettings(UnreadableDataStore(preferencesOf()))
            assertEquals(NotificationGate(enabled = true, hideContent = true), settings.notificationGate())
        }

    @Test
    fun hidingAndTheLockAreOnUntilARealReadThenTheStoredValues() =
        runTest {
            val file = UnreadableDataStore(preferencesOf())
            val settings = DataStoreAppSettings(file)
            val hide = mutableListOf<Boolean>()
            val lock = mutableListOf<Boolean>()
            backgroundScope.launch { settings.hideContentOutsideApp.collect { hide += it } }
            backgroundScope.launch { settings.appLockEnabled.collect { lock += it } }
            runCurrent()
            assertEquals(listOf(true), hide)
            assertEquals(listOf(true), lock)
            file.heal()
            advanceTimeBy(retryDelayMs(0) + 1)
            runCurrent()
            // Both off in the file: off once it was read.
            assertEquals(listOf(true, false), hide)
            assertEquals(listOf(true, false), lock)
        }

    @Test
    fun theLockStaysOnWhenTheFileSaysOn() =
        runTest {
            val file = UnreadableDataStore(preferencesOf(booleanPreferencesKey("app_lock_enabled") to true))
            val lock = mutableListOf<Boolean>()
            backgroundScope.launch { DataStoreAppSettings(file).appLockEnabled.collect { lock += it } }
            runCurrent()
            file.heal()
            advanceTimeBy(retryDelayMs(0) + 1)
            runCurrent()
            assertEquals(listOf(true), lock.distinct())
        }

    @Test
    fun otherSettingsKeepTheirDefaultsOnAFailedFirstRead() =
        runTest {
            val settings = DataStoreAppSettings(UnreadableDataStore(preferencesOf()))
            val seen = mutableListOf<Boolean>()
            backgroundScope.launch { settings.notificationsEnabled.collect { seen += it } }
            runCurrent()
            assertEquals(listOf(true), seen)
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
