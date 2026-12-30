package app.mailcrane.settings

import android.app.Application
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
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
            debugTools = { Text("debug tools") },
            trustedImages = { Text("trusted images page") },
            blockedSenders = { Text("blocked senders page") },
            smimeCertificates = { Text("smime page") },
            pgpKeys = { Text("pgp page") },
        )

    /** The groups and the screens they open, by hand (#1282): every app-wide setting lives on one of them. */
    private val screens = SETTINGS_GROUPS + SettingsScreenId.PushWakeUps

    /**
     * Where each app-wide setting lives after #1282, written by hand from the issue: a key that moves, or a new one
     * the map doesn't name, fails here.
     */
    private val homes =
        mapOf(
            "group_by_conversation" to SettingsScreenId.General,
            "mark_read_mode" to SettingsScreenId.General,
            "after_move_action" to SettingsScreenId.General,
            "start_view" to SettingsScreenId.General,
            "undo_send_seconds" to SettingsScreenId.General,
            "attachment_reminder" to SettingsScreenId.General,
            "swipe_right" to SettingsScreenId.General,
            "swipe_left" to SettingsScreenId.General,
            "notifications_enabled" to SettingsScreenId.Notifications,
            "always_on_sync" to SettingsScreenId.Notifications,
            "account_notifications" to SettingsScreenId.Notifications,
            "unifiedpush.enabled" to SettingsScreenId.PushWakeUps,
            "theme_mode" to SettingsScreenId.Appearance,
            "dynamic_color" to SettingsScreenId.Appearance,
            "dark_message_bodies" to SettingsScreenId.Appearance,
            "mailbox_density" to SettingsScreenId.Appearance,
            "contact_photos" to SettingsScreenId.Appearance,
            "clean_links" to SettingsScreenId.PrivacyAndSecurity,
            "confirm_links" to SettingsScreenId.PrivacyAndSecurity,
            "blocked_senders" to SettingsScreenId.PrivacyAndSecurity,
            "hide_content_outside_app" to SettingsScreenId.PrivacyAndSecurity,
            "app_lock_enabled" to SettingsScreenId.PrivacyAndSecurity,
            "app_lock_timeout_seconds" to SettingsScreenId.PrivacyAndSecurity,
            "app_lock_allow_screenshots" to SettingsScreenId.PrivacyAndSecurity,
            "background_download" to SettingsScreenId.Advanced,
            "smime_certificates" to SettingsScreenId.Advanced,
            "pgp_keys" to SettingsScreenId.Advanced,
        )

    private val heading = SemanticsMatcher.keyIsDefined(SemanticsProperties.Heading)

    private fun show(
        screen: SettingsScreenId,
        onOpen: (SettingsScreenId) -> Unit = {},
    ) = compose.setContent {
        MailcraneTheme { SettingsGroupScreen(screen, GroupSettings(), sections, onBack = {}, onOpen = onOpen) }
    }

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
        assertEquals("every app-wide key has a home", homes.keys, appWide.map { it.key }.toSet())
        for (entry in appWide) {
            assertEquals(entry.key, homes[entry.key], entry.screen)
            assertTrue("${entry.key}: ${entry.screen} isn't shown", entry.screen in screens)
            key = entry.key
            for (each in screens) {
                screen = each
                compose.waitForIdle()
                val shown = compose.onAllNodesWithTag("settings-highlight").fetchSemanticsNodes().size
                assertEquals("${entry.key} on $each", if (each == entry.screen) 1 else 0, shown)
            }
        }
    }

    @Test
    fun generalShowsItsFourSectionsInOrder() {
        show(SettingsScreenId.General)
        val tops =
            listOf("Conversations", "Reading", "Writing", "Swipe actions").map { name ->
                val nodes = compose.onAllNodes(hasText(name) and heading).fetchSemanticsNodes()
                assertEquals("one $name heading", 1, nodes.size)
                // Unclipped: headings below the fold would all read as the viewport's bottom edge.
                nodes.single().positionInRoot.y
            }
        assertTrue("headings in order", tops.zipWithNext().all { (a, b) -> a < b })
    }

    @Test
    fun notificationsNoLongerShowsPush() {
        show(SettingsScreenId.Notifications)
        compose.onAllNodesWithText("push").assertCountEquals(0)
    }

    /** Three items only with Debug tools, which hides itself in release builds (2 items there: #1502). */
    @Test
    fun advancedShowsItsItemsAndOneOpensPushWakeUps() {
        val opened = mutableListOf<SettingsScreenId>()
        show(SettingsScreenId.Advanced, onOpen = { opened += it })
        compose.onAllNodesWithText("advanced").assertCountEquals(1)
        compose.onAllNodesWithText("debug tools").assertCountEquals(1)
        compose.onNodeWithTag("group-PushWakeUps").assert(hasText("Push wake-ups")).performClick()
        assertEquals(listOf(SettingsScreenId.PushWakeUps), opened)
    }

    /** #669: with the crypto flag on, Advanced opens the S/MIME certificates; the screen is the section's page. */
    @Test
    fun advancedOpensTheSmimeCertificatesWithTheFlagOn() {
        val opened = mutableListOf<SettingsScreenId>()
        show(SettingsScreenId.Advanced, onOpen = { opened += it })
        compose
            .onNodeWithTag("group-SmimeCertificates")
            .assert(hasText("S/MIME certificates"))
            .assert(hasText("A standard for signed and encrypted mail used by many employers"))
            .performClick()
        assertEquals(listOf(SettingsScreenId.SmimeCertificates), opened)
    }

    @Test
    fun theSmimeScreenIsThePage() {
        show(SettingsScreenId.SmimeCertificates)
        compose.onAllNodesWithText("smime page").assertCountEquals(1)
    }

    /** #669: with the flag off there is no section: no row under Advanced, and the screen can't be reached. */
    @Test
    fun theFlagOffLeavesNoSmimeRowAndNoRoute() {
        val off = sections.copy(smimeCertificates = null)
        var screen by mutableStateOf(SettingsScreenId.Advanced)
        compose.setContent {
            MailcraneTheme { SettingsGroupScreen(screen, GroupSettings(), off, onBack = {}) }
        }
        compose.onAllNodesWithTag("group-SmimeCertificates").assertCountEquals(0)
        compose.onAllNodesWithText("S/MIME certificates").assertCountEquals(0)
        // A screen restored after the flag went off shows Advanced, not an empty page.
        screen = SettingsScreenId.SmimeCertificates
        compose.waitForIdle()
        compose.onAllNodesWithText("advanced").assertCountEquals(1)
        compose.onAllNodesWithText("smime page").assertCountEquals(0)
    }

    /** #529: with the crypto flag on, Advanced opens the OpenPGP keys; the screen is the section's page. */
    @Test
    fun advancedOpensTheOpenPgpKeysWithTheFlagOn() {
        val opened = mutableListOf<SettingsScreenId>()
        show(SettingsScreenId.Advanced, onOpen = { opened += it })
        compose
            .onNodeWithTag("group-PgpKeys")
            .assert(hasText("OpenPGP keys"))
            .performClick()
        assertEquals(listOf(SettingsScreenId.PgpKeys), opened)
    }

    @Test
    fun theOpenPgpScreenIsThePage() {
        show(SettingsScreenId.PgpKeys)
        compose.onAllNodesWithText("pgp page").assertCountEquals(1)
    }

    /** #529: with the flag off there is no row under Advanced, and a restored screen shows Advanced. */
    @Test
    fun theFlagOffLeavesNoOpenPgpRowAndNoRoute() {
        val off = sections.copy(pgpKeys = null)
        var screen by mutableStateOf(SettingsScreenId.Advanced)
        compose.setContent {
            MailcraneTheme { SettingsGroupScreen(screen, GroupSettings(), off, onBack = {}) }
        }
        compose.onAllNodesWithTag("group-PgpKeys").assertCountEquals(0)
        screen = SettingsScreenId.PgpKeys
        compose.waitForIdle()
        compose.onAllNodesWithText("advanced").assertCountEquals(1)
        compose.onAllNodesWithText("pgp page").assertCountEquals(0)
    }

    /** #2024: Privacy & security opens every account's trusted picture senders, a page with no registry key. */
    @Test
    fun privacyOpensTheTrustedPictureSendersPage() {
        val opened = mutableListOf<SettingsScreenId>()
        show(SettingsScreenId.PrivacyAndSecurity, onOpen = { opened += it })
        compose
            .onNodeWithTag("group-TrustedImages")
            .assert(hasText("Pictures from senders you trust"))
            .assert(hasText("Each account keeps its own list.", substring = true))
            .performClick()
        assertEquals(listOf(SettingsScreenId.TrustedImages), opened)
    }

    @Test
    fun theTrustedPictureSendersScreenIsThePage() {
        show(SettingsScreenId.TrustedImages)
        compose.onAllNodesWithText("trusted images page").assertCountEquals(1)
    }

    /** #3025: Privacy & security opens every account's blocked senders. */
    @Test
    fun privacyOpensTheBlockedSendersPage() {
        val opened = mutableListOf<SettingsScreenId>()
        show(SettingsScreenId.PrivacyAndSecurity, onOpen = { opened += it })
        compose
            .onNodeWithTag("group-BlockedSenders")
            .performScrollTo()
            .assert(hasText("Blocked senders"))
            .performClick()
        assertEquals(listOf(SettingsScreenId.BlockedSenders), opened)
    }

    @Test
    fun theBlockedSendersScreenIsThePage() {
        show(SettingsScreenId.BlockedSenders)
        compose.onAllNodesWithText("blocked senders page").assertCountEquals(1)
    }

    @Test
    fun pushWakeUpsShowsUnifiedPush() {
        show(SettingsScreenId.PushWakeUps)
        compose.onAllNodesWithText("push").assertCountEquals(1)
        compose.onAllNodes(hasText("Push wake-ups") and heading).assertCountEquals(1)
    }
}
