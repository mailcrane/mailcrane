package app.mailcrane.settings

import android.app.Application
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import app.mailcrane.settings.groups.GroupSections
import app.mailcrane.settings.groups.GroupSettings
import app.mailcrane.settings.groups.LocalSettingsHighlight
import app.mailcrane.settings.groups.SettingsGroupScreen
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Every app-wide setting has one home among the groups (#774), the one the registry (#772 part 1) names. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class SettingsGroupsTest {
    @get:Rule
    val compose = createComposeRule()

    // Stand-ins for the sections that read their own settings through Hilt.
    private val sections =
        GroupSections(
            reading = { Text("reading") },
            startView = { Text("start view") },
            notifications = { Text("notifications") },
            push = { Text("push") },
            appLock = { Text("app lock") },
            advanced = { Text("advanced") },
        )

    @Test
    fun everyAppWideSettingIsOnItsRegistryScreenAndNoOther() {
        var screen by mutableStateOf(SETTINGS_GROUPS.first())
        var key by mutableStateOf<String?>(null)
        compose.setContent {
            MailcraneTheme {
                CompositionLocalProvider(LocalSettingsHighlight provides key) {
                    SettingsGroupScreen(screen, GroupSettings(), sections, onBack = {})
                }
            }
        }
        // About is its own screen, not a group.
        val appWide = settingsRegistry.filter { it.scope == SettingScope.App && it.screen != SettingsScreenId.About }
        assertTrue(appWide.size > 10)
        for (entry in appWide) {
            assertTrue("${entry.key}: ${entry.screen} isn't a group", entry.screen in SETTINGS_GROUPS)
            key = entry.key
            for (group in SETTINGS_GROUPS) {
                screen = group
                compose.waitForIdle()
                val shown = compose.onAllNodesWithTag("settings-highlight").fetchSemanticsNodes().size
                assertEquals("${entry.key} on $group", if (group == entry.screen) 1 else 0, shown)
            }
        }
    }
}
