package app.mailcrane.settings

import android.app.Application
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.datastore.preferences.core.Preferences
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class SettingsRegistryTest {
    @get:Rule
    val compose = createComposeRule()

    private val app: Application = ApplicationProvider.getApplicationContext()
    private val accounts = listOf(SearchAccount(1, "Ann"), SearchAccount(2, "Bob"))

    private fun search(query: String) = searchSettings(query, accounts, app::getString)

    @Test
    fun everyStoredSettingIsInTheRegistry() {
        // #772: the orphan test. Every DataStore key the app keeps is a setting in the registry, or named
        // internal on purpose.
        val stored =
            DataStoreAppSettings::class.java.declaredFields
                .filter { Preferences.Key::class.java.isAssignableFrom(it.type) }
                .map {
                    it.isAccessible = true
                    (it.get(null) as Preferences.Key<*>).name
                }
        assertTrue("found the keys", stored.size > 10)
        val registered = settingsRegistry.map { it.key }.toSet()
        val missing = stored.filter { it !in registered && it !in internalSettingKeys }
        assertEquals("settings missing from the registry", emptyList<String>(), missing)
        // And the per-account settings.
        for (key in listOf("signature", "save_sent", "account_color", "authserv_id", "rules", "sign_in")) {
            assertTrue(key, settingsRegistry.any { it.key == key && it.scope == SettingScope.Account })
        }
        assertEquals("keys are unique", registered.size, settingsRegistry.size)
    }

    @Test
    fun searchMatchesTitlesSummariesAndSynonymsIgnoringCaseAndAccents() {
        for (query in listOf("theme", "DARK", "night", "Thème")) {
            assertTrue(query, search(query).any { it.entry.key == "theme_mode" })
        }
        for (query in listOf("password", "sign in")) {
            assertTrue(query, search(query).any { it.entry.key == "sign_in" })
        }
        assertTrue(search("").isEmpty())
        assertTrue(search("   ").isEmpty())
        assertTrue(search("zzz-no-such-setting").isEmpty())
    }

    @Test
    fun resultsSayWhereTheSettingLivesAndNameTheAccount() {
        val theme = search("theme").first { it.entry.key == "theme_mode" }
        assertEquals("Appearance › Theme", theme.breadcrumb.replace(theme.title, "Theme"))
        val signatures = search("signature").filter { it.entry.key == "signature" }
        assertEquals(listOf(1L, 2L), signatures.map { it.accountId })
        assertTrue(signatures[0].breadcrumb.startsWith("Ann › "))
        assertTrue(signatures[1].breadcrumb.startsWith("Bob › "))
    }

    @Test
    fun theScreenSaysWhenNothingMatchesAndReadsEachResultWithItsPlace() {
        val results = search("signature")
        compose.setContent {
            MailcraneTheme {
                SettingsSearchContent(SettingsSearchState("signature", results), {}, { _, _, _ -> }, {})
            }
        }
        compose.onAllNodesWithText("No settings match").assertCountEquals(0)
        val first = results.first()
        compose
            .onAllNodes(hasContentDescription("${first.title}, in ${first.breadcrumb}"))
            .assertCountEquals(1)
    }

    @Test
    fun noMatchesSaysSo() {
        compose.setContent {
            MailcraneTheme { SettingsSearchContent(SettingsSearchState("zzz", emptyList()), {}, { _, _, _ -> }, {}) }
        }
        compose.onNodeWithText("No settings match").assertExists()
    }
}
