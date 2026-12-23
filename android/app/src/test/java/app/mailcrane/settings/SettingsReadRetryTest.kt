package app.mailcrane.settings

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.preferencesOf
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test
import java.io.IOException

@OptIn(ExperimentalCoroutinesApi::class)
class SettingsReadRetryTest {
    @Test
    fun aFailedReadAfterAGoodOneKeepsWhatWasRead() =
        runTest {
            // #2634 review: hiding read as on stays on through a failed read, never the default (off).
            val file =
                FailingOnDemandDataStore(preferencesOf(booleanPreferencesKey("hide_content_outside_app") to true))
            val seen = mutableListOf<Boolean>()
            backgroundScope.launch { DataStoreAppSettings(file).hideContentOutsideApp.collect { seen += it } }
            runCurrent()
            assertEquals(listOf(true), seen)
            assertEquals(1, file.reads)
            file.fail()
            runCurrent()
            advanceTimeBy(retryDelayMs(0) + 1)
            runCurrent()
            // Read again after the pause, and never the default in between.
            assertEquals(listOf(true), seen.distinct())
            assertEquals(2, file.reads)
        }

    @Test
    fun theRetryPauseGrowsAndIsCapped() {
        assertEquals(1_000L, retryDelayMs(0))
        assertEquals(2_000L, retryDelayMs(1))
        assertEquals(60_000L, retryDelayMs(6))
        assertEquals(60_000L, retryDelayMs(Long.MAX_VALUE))
    }
}

/** A settings file that holds [initial], and whose current read fails when told to, once. */
private class FailingOnDemandDataStore(
    initial: Preferences,
) : DataStore<Preferences> {
    private val state = MutableStateFlow(initial)
    private val failure = MutableStateFlow(false)

    /** How many reads were started. */
    var reads = 0

    fun fail() {
        failure.value = true
    }

    override val data: Flow<Preferences> =
        flow {
            reads++
            combine(state, failure) { prefs, fail -> prefs to fail }.collect { (prefs, fail) ->
                if (fail) {
                    failure.value = false
                    throw IOException("The settings file can't be read")
                }
                emit(prefs)
            }
        }

    override suspend fun updateData(transform: suspend (t: Preferences) -> Preferences): Preferences {
        val next = transform(state.value)
        state.value = next
        return next
    }
}
