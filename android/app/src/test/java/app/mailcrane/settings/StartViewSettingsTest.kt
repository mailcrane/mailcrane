package app.mailcrane.settings

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.core.AccountSummary
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class StartViewSettingsTest {
    @get:Rule
    val compose = createComposeRule()

    private val ann = AccountSummary(1, "ann@example.org", "Ann")
    private val bob = AccountSummary(2, "bob@example.com", "Bob")

    @Test
    fun storedValuesRoundTripAndOddOnesMeanLastUsed() {
        for (v in listOf(StartView.Unified, StartView.Last, StartView.Account(42))) {
            assertEquals(v, StartView.decode(StartView.encode(v)))
        }
        for (odd in listOf(null, "", "account:", "account:x", "account:-3", "account:0", "inbox")) {
            assertEquals(odd, StartView.Last, StartView.decode(odd))
        }
    }

    @Test
    fun theUnifiedInboxIsOfferedOnlyWithTwoAccounts() {
        assertEquals(listOf(StartView.Account(1), StartView.Last), startViewChoices(listOf(ann)))
        assertEquals(
            listOf(StartView.Unified, StartView.Account(1), StartView.Account(2), StartView.Last),
            startViewChoices(listOf(ann, bob)),
        )
    }

    @Test
    fun picksAChoice() {
        var picked: StartView by mutableStateOf(StartView.Last)
        compose.setContent { MailcraneTheme { StartViewContent(listOf(ann, bob), picked) { picked = it } } }
        compose.choiceRow("Open the app on").assertTextContains("Last used").performClick()
        // The same choices in the same order as before #1281.
        // Each address between U+2066 and U+2069 (an LTR isolate), as the label shows it (#1449).
        val labels =
            listOf("All inboxes", "\u2066ann@example.org\u2069 inbox", "\u2066bob@example.com\u2069 inbox", "Last used")
        assertEquals(labels, compose.choiceLabels())
        compose.choice("Last used").assertIsSelected()
        compose.choice("\u2066bob@example.com\u2069 inbox").performClick()
        assertEquals(StartView.Account(2), picked)
        compose.choiceRow("Open the app on").assertTextContains("\u2066bob@example.com\u2069 inbox").performClick()
        compose.choice("All inboxes").performClick()
        assertEquals(StartView.Unified, picked)
    }

    @Test
    fun aRemovedAccountShowsAsLastUsed() {
        compose.setContent { MailcraneTheme { StartViewContent(listOf(ann), StartView.Account(2)) {} } }
        compose.choiceRow("Open the app on").assertTextContains("Last used").performClick()
        // Not one of the choices, so none is chosen in the list.
        compose.onAllNodes(isRadioButton and isSelected()).assertCountEquals(0)
    }

    @Test
    fun beforeTheSettingIsReadTheRowShowsNoValueAndATapOpensNothing() {
        // #581: "Last used" showed selected until DataStore's first value, then flipped to the stored choice.
        var picked: StartView? = null
        compose.setContent { MailcraneTheme { StartViewContent(listOf(ann, bob), null) { picked = it } } }
        compose.onNodeWithText("Last used").assertDoesNotExist()
        // Enabled, so the row doesn't flash grey on every visit (#684 review).
        compose.choiceRow("Open the app on").assertIsEnabled().performClick()
        compose.onNodeWithText("Cancel").assertDoesNotExist()
        compose.onAllNodes(isRadioButton).assertCountEquals(0)
        assertNull(picked)
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun theViewModelShowsNothingUntilTheStoredChoiceIsRead() =
        runTest {
            Dispatchers.setMain(UnconfinedTestDispatcher(testScheduler))
            try {
                val settings = GatedAppSettings().apply { stored.start.value = StartView.Account(2) }
                val vm = StartViewSettingsViewModel(settings)
                backgroundScope.launch { vm.startView.collect {} }
                runCurrent()
                assertNull("not read yet, not Last used", vm.startView.value)
                settings.open()
                runCurrent()
                assertEquals(StartView.Account(2), vm.startView.value)
            } finally {
                Dispatchers.resetMain()
            }
        }
}
