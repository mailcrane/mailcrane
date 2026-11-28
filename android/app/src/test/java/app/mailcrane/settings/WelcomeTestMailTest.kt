package app.mailcrane.settings

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.debug.DebugTools
import app.mailcrane.debug.NoDebugTools
import app.mailcrane.ui.components.WelcomeState
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #607: the first-run screen offers "Load test mail" in debug builds only. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class WelcomeTestMailTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private class FakeTools : DebugTools {
        var loads = 0
        override val available = true

        override suspend fun loadFixtures(): Int {
            loads++
            return 12
        }
    }

    private fun show(
        tools: DebugTools,
        onAccountsChanged: () -> Unit = {},
    ) {
        val viewModel = DebugToolsViewModel(tools)
        compose.setContent {
            MailcraneTheme {
                WelcomeState(
                    onAddAccount = {},
                    extra = { WelcomeTestMailButton(onAccountsChanged = onAccountsChanged, viewModel = viewModel) },
                )
            }
        }
    }

    /** Release builds bind NoDebugTools: no button, only "Add account". */
    @Test
    fun aReleaseBuildShowsNoTestMail() {
        assertFalse(NoDebugTools.available)
        show(NoDebugTools)
        compose.onNodeWithText("Add account").assertExists()
        compose.onNodeWithText("Load test mail").assertDoesNotExist()
    }

    @Test
    fun aDebugBuildLoadsTheFixturesAndRefreshesTheAccounts() {
        val tools = FakeTools()
        var refreshed = 0
        show(tools, onAccountsChanged = { refreshed++ })
        compose.onNodeWithText("Load test mail").performClick()
        compose.waitForIdle()
        assertEquals(1, tools.loads)
        assertEquals(1, refreshed)
    }
}
