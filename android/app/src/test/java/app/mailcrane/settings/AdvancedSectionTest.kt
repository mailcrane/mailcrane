package app.mailcrane.settings

import android.app.Application
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class AdvancedSectionTest {
    @get:Rule
    val compose = createComposeRule()

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun wifiOnlyIsTheDefaultAndAChoiceIsSaved() =
        runTest {
            val settings = FakeAppSettings()
            val vm = AdvancedSettingsViewModel(settings)
            backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) { vm.backgroundDownload.collect {} }
            assertEquals(BackgroundDownloadSetting.WIFI_ONLY, vm.backgroundDownload.value)
            vm.setBackgroundDownload(BackgroundDownloadSetting.NEVER)
            assertEquals(BackgroundDownloadSetting.NEVER, settings.backgroundDownload.value)
            assertEquals(BackgroundDownloadSetting.NEVER, vm.backgroundDownload.value)
        }

    @Test
    fun theSectionIsOneRowWhoseListReportsAPick() {
        var chosen: BackgroundDownloadSetting? = null
        compose.setContent {
            MailcraneTheme {
                AdvancedContent(BackgroundDownloadSetting.WIFI_ONLY) { chosen = it }
            }
        }
        compose.onNodeWithText("Advanced").assertIsDisplayed()
        // One row with the current value; the choices show only once it is tapped (#1281).
        compose.choiceRow("Download messages in the background").assertTextContains("On Wi-Fi only")
        compose.onNodeWithText("Never").assertDoesNotExist()
        compose.choiceRow("Download messages in the background").performClick()
        compose.choice("On Wi-Fi only").assertIsSelected()
        compose.choice("Never").assertIsDisplayed()
        compose.choice("Always (also on mobile data)").performClick()
        assertEquals(BackgroundDownloadSetting.ALWAYS, chosen)
        compose.onNodeWithText("Cancel").assertDoesNotExist()
    }
}
