package app.mailcrane.settings

import android.app.Application
import android.content.Intent
import android.provider.Settings
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.sync.BatteryOptimisation
import app.mailcrane.ui.folders.FolderDrawer
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * Every way into Settings, or out of it into the phone's settings, still lands in the right place after the
 * redesign (#776, #772 part 4). The others (Create rule from a message, each account's page and its Rules
 * and Server settings) are covered by `RuleDraftTest`, `AccountPageStructureTest` and `SettingsStructureTest`.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class SettingsEntryPointsTest {
    @get:Rule
    val compose = createComposeRule()

    private val app: Application = ApplicationProvider.getApplicationContext()

    private val folders =
        listOf(
            FolderSummary(id = 1, displayName = "INBOX", role = FolderRole.INBOX, depth = 0u, unreadCount = 0u),
            FolderSummary(id = 2, displayName = "Work", role = null, depth = 0u, unreadCount = 0u),
        )

    /** Where the row with [text] is, from the top (the drawer fits the screen, so no scrolling moves it). */
    private fun top(text: String): Float {
        val node = compose.onNodeWithText(text).fetchSemanticsNode()
        return node.positionInRoot.y
    }

    /** The intent the app last started, as Android would get it. */
    private fun started(): Intent = shadowOf(app).nextStartedActivity ?: error("nothing started")

    @Test
    fun theDrawersSettingsIsLastAndOpensSettings() {
        var opened = 0
        compose.setContent {
            MailcraneTheme {
                FolderDrawer(
                    folders = folders,
                    selectedFolderId = 1,
                    onSelect = {},
                    onOpenSettings = { opened++ },
                    onOpenLocalDrafts = {},
                    onManageFolders = {},
                )
            }
        }
        // Last in its list, after everything (there is no Help entry), as #772 cites Android's guidance.
        val settings = top("Settings")
        assertTrue("after Manage folders", settings > top("Manage folders"))
        assertTrue("after Drafts on this device", settings > top("Drafts on this device"))
        compose.onNodeWithText("Settings").performClick()
        assertEquals(1, opened)
    }

    @Test
    fun theBatteryExplainerOpensThePhonesBatterySettings() {
        // It opens the system's list, not a screen of ours.
        assertTrue(BatteryOptimisation.openSettings(app))
        assertEquals(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS, started().action)
    }

    @Test
    fun anAccountsNotificationsRowOpensThatAccountsChannel() {
        openNotificationSettings(app, AccountSummary(7, "ann@example.com", "Ann"))
        val intent = started()
        assertEquals(Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS, intent.action)
        assertEquals("mail-7", intent.getStringExtra(Settings.EXTRA_CHANNEL_ID))
        assertEquals(app.packageName, intent.getStringExtra(Settings.EXTRA_APP_PACKAGE))
    }
}
