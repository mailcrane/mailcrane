package app.mailcrane.settings

import android.app.Application
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.core.ReceiptPolicy
import app.mailcrane.core.SettingsFailure
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #264: the account's "Read receipts" row, Ask or Never, against a fake core. */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class ReadReceiptsSectionTest {
    @get:Rule
    val compose = createComposeRule()

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun theRowShowsAskAndPicksNever() {
        val core = FakeSettings()
        val vm = ReadReceiptsViewModel(core, 7)
        compose.setContent { MailcraneTheme { ReadReceiptsSection(7, viewModel = vm) } }
        compose.choiceRow("Read receipts").assertTextContains("Ask").performClick()
        assertEquals(listOf("Ask", "Never"), compose.choiceLabels())
        compose.choice("Ask").assertIsSelected()
        // Ask says that opening a message never sends one (#264, #263).
        compose
            .onNodeWithText(
                "When a sender asks for one, the message offers Send and Don’t send. Opening a message never sends one.",
            ).assertExists()
        compose.choice("Never").performClick()
        compose.waitForIdle()
        assertEquals(listOf(ReceiptPolicy.NEVER), core.receiptPolicySaves)
        assertEquals(ReceiptPolicy.NEVER, vm.policy.value)
        compose.choiceRow("Read receipts").assertTextContains("Never")
    }

    @Test
    fun aFailedSaveSetsItBack() {
        val core = FakeSettings().apply { receiptPolicyFailure = SettingsFailure.Storage() }
        val vm = ReadReceiptsViewModel(core, 7)
        vm.onChange(ReceiptPolicy.NEVER)
        assertEquals(listOf(ReceiptPolicy.NEVER), core.receiptPolicySaves)
        assertEquals(ReceiptPolicy.ASK, vm.policy.value)
    }

    @Test
    fun theSameChoiceSavesNothing() {
        val core = FakeSettings()
        val vm = ReadReceiptsViewModel(core, 7)
        vm.onChange(ReceiptPolicy.ASK)
        assertEquals(emptyList<ReceiptPolicy>(), core.receiptPolicySaves)
    }

    @Test
    fun aSettingThatCantBeReadHidesTheRow() {
        val core = FakeSettings().apply { readFailure = SettingsFailure.Storage() }
        val vm = ReadReceiptsViewModel(core, 7)
        assertNull(vm.policy.value)
        compose.setContent { MailcraneTheme { ReadReceiptsSection(7, viewModel = vm) } }
        compose.onNodeWithText("Read receipts").assertDoesNotExist()
        // Nothing to change, so nothing is saved.
        vm.onChange(ReceiptPolicy.NEVER)
        assertEquals(emptyList<ReceiptPolicy>(), core.receiptPolicySaves)
    }
}
