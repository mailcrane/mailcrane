package app.mailcrane.settings

import android.app.Application
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.performClick
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.emptyPreferences
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class ReadingSettingsTest {
    @get:Rule
    val compose = createComposeRule()

    /** A settings file kept in memory; a second [DataStoreAppSettings] on it is the app after a restart. */
    private class MemoryDataStore : DataStore<Preferences> {
        override val data = MutableStateFlow(emptyPreferences())

        override suspend fun updateData(transform: suspend (t: Preferences) -> Preferences): Preferences {
            val next = transform(data.value)
            data.value = next
            return next
        }
    }

    @Test
    fun defaultsKeepTodaysBehaviour() =
        runTest {
            val settings = DataStoreAppSettings(MemoryDataStore())
            assertEquals(MarkReadMode.ON_OPEN, settings.markReadMode.first())
            assertEquals(AfterMoveAction.LIST, settings.afterMoveAction.first())
        }

    @Test
    fun bothChoicesSurviveARestart() =
        runTest {
            val file = MemoryDataStore()
            DataStoreAppSettings(file).apply {
                setMarkReadMode(MarkReadMode.AFTER_DELAY)
                setAfterMoveAction(AfterMoveAction.PREVIOUS)
            }
            val restarted = DataStoreAppSettings(file)
            assertEquals(MarkReadMode.AFTER_DELAY, restarted.markReadMode.first())
            assertEquals(AfterMoveAction.PREVIOUS, restarted.afterMoveAction.first())
        }

    @Test
    fun theSectionShowsAndChangesBothChoices() {
        var markRead by mutableStateOf(MarkReadMode.ON_OPEN)
        var afterMove by mutableStateOf(AfterMoveAction.LIST)
        compose.setContent {
            MailcraneTheme {
                // In a column, as on its screen: alone, the two rows would overlap and a tap would hit the top one.
                Column { ReadingContent(markRead, { markRead = it }, afterMove, { afterMove = it }) }
            }
        }
        // Two rows, each with its current value (#1281).
        compose.choiceRow("Mark as read").assertTextContains("When opened")
        compose.choiceRow("After deleting or moving").assertTextContains("Back to the list")
        compose.choiceRow("Mark as read").performClick()
        compose.choice("When opened").assertIsSelected()
        compose.choice("Only by hand").performClick()
        compose.choiceRow("After deleting or moving").performClick()
        compose.choice("Back to the list").assertIsSelected()
        compose.choice("Show next message").performClick()
        assertEquals(MarkReadMode.MANUAL, markRead)
        assertEquals(AfterMoveAction.NEXT, afterMove)
        compose.choiceRow("Mark as read").assertTextContains("Only by hand")
    }
}
