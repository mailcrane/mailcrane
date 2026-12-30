package app.mailcrane.settings

import android.app.Application
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.SaverScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.datastore.preferences.core.Preferences
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.push.UnifiedPushState
import app.mailcrane.security.CryptoUi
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
        for (key in listOf(
            "display_name",
            "signature",
            "save_sent",
            "account_color",
            "authserv_id",
            "rules",
            "sign_in",
        )) {
            assertTrue(key, settingsRegistry.any { it.key == key && it.scope == SettingScope.Account })
        }
        assertEquals("keys are unique", registered.size, settingsRegistry.size)
        // The push switch is kept in its own SharedPreferences file (#816 review).
        val push = UnifiedPushState::class.java

        fun const(name: String) = push.getDeclaredField(name).apply { isAccessible = true }.get(null) as String
        assertTrue("push switch", "${const("FILE")}.${const("KEY_ENABLED")}" in registered)
    }

    @Test
    fun searchMatchesTitlesSummariesAndSynonymsIgnoringCaseAndAccents() {
        for (query in listOf("theme", "DARK", "night", "Thème")) {
            assertTrue(query, search(query).any { it.entry.key == "theme_mode" })
        }
        for (query in listOf("password", "sign in")) {
            assertTrue(query, search(query).any { it.entry.key == "sign_in" })
        }
        // #816 review: punctuation, hyphens and several words.
        assertTrue("wifi", search("wifi").any { it.entry.key == "background_download" })
        assertTrue("sign off", search("sign off").any { it.entry.key == "signature" })
        // #1284: the name recipients see, per account.
        for (query in listOf("your name", "sender name", "from name")) {
            assertTrue(query, search(query).any { it.entry.key == "display_name" })
        }
        // #1283 self-review: words the old, longer summaries carried still find their setting.
        for ((query, key) in listOf(
            "face unlock" to "app_lock_enabled",
            "utm" to "clean_links",
            "tracking parameters" to "clean_links",
            "IMAP gateway" to "unifiedpush.enabled",
            "JMAP" to "unifiedpush.enabled",
            "permanent notification" to "always_on_sync",
            "initials" to "contact_photos",
        )) {
            assertTrue(query, search(query).any { it.entry.key == key })
        }
        assertTrue("dark theme", search("dark theme").any { it.entry.key == "theme_mode" })
        assertTrue("theme dark", search("theme dark").any { it.entry.key == "theme_mode" })
        assertTrue("unifiedpush", search("UnifiedPush").any { it.entry.key == "unifiedpush.enabled" })
        assertTrue(search("").isEmpty())
        assertTrue(search("   ").isEmpty())
        assertTrue(search("zzz-no-such-setting").isEmpty())
    }

    @Test
    fun resultsSayWhereTheSettingLivesAndNameTheAccount() {
        // The place only, not the setting's own title again (#816 review).
        val theme = search("theme").first { it.entry.key == "theme_mode" }
        assertEquals("Appearance", theme.breadcrumb)
        val signatures = search("signature").filter { it.entry.key == "signature" }
        assertEquals(listOf(1L, 2L), signatures.map { it.accountId })
        assertEquals(listOf("Ann", "Bob"), signatures.map { it.breadcrumb })
    }

    @Test
    fun regroupedSettingsAreFoundWithTheirNewPlace() {
        // #1282: General took Inbox and reading, Writing and Swipe actions; UnifiedPush moved below Advanced.
        val expected =
            mapOf(
                "undo" to ("undo_send_seconds" to "General"),
                // #3019: found by its synonyms too.
                "forgot" to ("attachment_reminder" to "General"),
                "swipe" to ("swipe_right" to "General"),
                "conversation" to ("group_by_conversation" to "General"),
                "push" to ("unifiedpush.enabled" to "Advanced › Push wake-ups"),
            )
        for ((query, place) in expected) {
            val (key, breadcrumb) = place
            val result = search(query).firstOrNull { it.entry.key == key }
            assertEquals(query, breadcrumb, result?.breadcrumb)
        }
        assertEquals("General", search("swipe").first { it.entry.key == "swipe_left" }.breadcrumb)
    }

    /** #3025: Blocked senders is found by its name and by what people call it. */
    @Test
    fun blockedSendersIsFoundOnPrivacyAndSecurity() {
        for (query in listOf("blocked senders", "unblock", "spam")) {
            val result = search(query).firstOrNull { it.entry.key == "blocked_senders" }
            assertEquals(query, SettingsScreenId.PrivacyAndSecurity, result?.entry?.screen)
        }
    }

    @Test
    fun soundAndVibrationLandOnNotifications() {
        // #1503: each account's sound and vibration are rows on Notifications, under this entry's header.
        for (query in listOf("sound", "vibration", "notification sound", "ringtone")) {
            val result = search(query).firstOrNull { it.entry.key == "account_notifications" }
            assertEquals(query, "Notifications", result?.breadcrumb)
            assertEquals(query, SettingsScreenId.Notifications, result?.entry?.screen)
        }
    }

    @Test
    fun theScreenIsSavedByNameAndARemovedNameOpensTheTopLevel() {
        // #1282: a config change restores General or Push wake-ups; a name an update removed doesn't fail.
        val scope = SaverScope { true }
        for (screen in SettingsScreenId.entries) {
            val saved = with(settingsScreenIdSaver) { scope.save(screen) }
            assertEquals(screen.name, saved)
            assertEquals(screen, settingsScreenIdSaver.restore(saved!!))
        }
        assertEquals(SettingsScreenId.Top, settingsScreenIdSaver.restore("InboxAndReading"))
        assertEquals(SettingsScreenId.Advanced, SettingsScreenId.PushWakeUps.parent)
        // #2024: the trusted picture senders' page Back returns to Privacy & security, where it opened.
        assertEquals(SettingsScreenId.PrivacyAndSecurity, SettingsScreenId.TrustedImages.parent)
        assertEquals(SettingsScreenId.PrivacyAndSecurity, settingsBack(SettingsScreenId.TrustedImages))
        // #3025: as the blocked senders' page.
        assertEquals(SettingsScreenId.PrivacyAndSecurity, settingsBack(SettingsScreenId.BlockedSenders))
        assertEquals(SettingsScreenId.Top, SettingsScreenId.Advanced.parent)
        assertEquals(null, SettingsScreenId.Top.parent)
        // #669: the S/MIME certificates' Back returns to Advanced, where they opened.
        assertEquals(SettingsScreenId.Advanced, settingsBack(SettingsScreenId.SmimeCertificates))
        assertEquals(SettingsScreenId.Advanced, settingsBack(SettingsScreenId.PgpKeys))
    }

    @Test
    fun backFromPushWakeUpsGoesToAdvancedThenTheTopLevel() {
        // #1282 criterion 4: the step SettingsScreen's Back (arrow and system Back) takes.
        var screen = SettingsScreenId.PushWakeUps
        screen = settingsBack(screen)
        assertEquals(SettingsScreenId.Advanced, screen)
        screen = settingsBack(screen)
        assertEquals(SettingsScreenId.Top, screen)
        assertEquals(SettingsScreenId.Top, settingsBack(SettingsScreenId.Top))
        for (group in SETTINGS_GROUPS) assertEquals(group.name, SettingsScreenId.Top, settingsBack(group))
    }

    @Test
    fun aConfigChangeRestoresGeneralAndPushWakeUps() {
        val restorer = StateRestorationTester(compose)
        var screen: MutableState<SettingsScreenId>? = null
        restorer.setContent {
            screen = rememberSaveable(stateSaver = settingsScreenIdSaver) { mutableStateOf(SettingsScreenId.Top) }
        }
        for (target in listOf(SettingsScreenId.General, SettingsScreenId.PushWakeUps)) {
            compose.runOnIdle { screen?.value = target }
            restorer.emulateSavedInstanceStateRestore()
            compose.runOnIdle { assertEquals(target, screen?.value) }
        }
    }

    /** #669: search finds S/MIME only with the crypto flag on, and then on Advanced. */
    @Test
    fun smimeIsFoundOnlyWithTheCryptoFlagOn() {
        fun keys(
            q: String,
            on: Boolean,
        ) = searchSettings(q, accounts, app::getString, SettingsShown(cryptoUi = on)).map { it.entry.key }
        for (query in listOf("S/MIME", "certificate", "p12", "pfx")) {
            assertTrue(query, "smime_certificates" !in keys(query, on = false))
            assertTrue(query, "smime_certificates" in keys(query, on = true))
        }
        val hit = searchSettings("S/MIME", accounts, app::getString, SettingsShown(cryptoUi = true))
        assertEquals(SettingsScreenId.Advanced, hit.single { it.entry.key == "smime_certificates" }.entry.screen)
    }

    /** #529: search finds the OpenPGP keys only with the crypto flag on, and then on Advanced. */
    @Test
    fun openPgpIsFoundOnlyWithTheCryptoFlagOn() {
        fun keys(
            q: String,
            on: Boolean,
        ) = searchSettings(q, accounts, app::getString, SettingsShown(cryptoUi = on)).map { it.entry.key }
        for (query in listOf("OpenPGP", "GPG", "fingerprint", "Autocrypt")) {
            assertTrue(query, "pgp_keys" !in keys(query, on = false))
            assertTrue(query, "pgp_keys" in keys(query, on = true))
        }
        val hit = searchSettings("OpenPGP", accounts, app::getString, SettingsShown(cryptoUi = true))
        assertEquals(SettingsScreenId.Advanced, hit.single { it.entry.key == "pgp_keys" }.entry.screen)
    }

    /** Review of #529: the account page's two OpenPGP switches are found, per account, only with the flag on. */
    @Test
    fun theAccountsOpenPgpSwitchesAreFoundOnlyWithTheCryptoFlagOn() {
        for ((query, key) in listOf(
            "Prefer encryption" to PGP_PREFER_ENCRYPT_KEY,
            "screen lock" to PGP_SCREEN_LOCK_KEY,
        )) {
            val off = searchSettings(query, accounts, app::getString, SettingsShown(cryptoUi = false))
            assertTrue(query, off.none { it.entry.key == key })
            val on = searchSettings(query, accounts, app::getString, SettingsShown(cryptoUi = true))
            assertTrue(query, on.any { it.entry.key == key && it.entry.screen == SettingsScreenId.Account })
        }
    }

    @Test
    fun theCryptoFlagDecidesTheDefault() {
        val was = CryptoUi.enabled
        try {
            CryptoUi.enabled = false
            assertEquals(false, SettingsShown().cryptoUi)
            CryptoUi.enabled = true
            assertEquals(true, SettingsShown().cryptoUi)
        } finally {
            CryptoUi.enabled = was
        }
    }

    @Test
    fun settingsTheScreenHidesAreLeftOut() {
        // #816 review: dynamic colour before Android 12, app-lock extras with the lock off, always-on sync
        // with notifications off, the start view with no accounts.
        val hidden = SettingsShown(sdk = 30, appLockOn = false, notificationsOn = false, accountCount = 0)

        fun keys(q: String) = searchSettings(q, accounts, app::getString, hidden).map { it.entry.key }
        assertTrue(keys("colours").none { it == "dynamic_color" })
        assertTrue(keys("lock").none { it == "app_lock_timeout_seconds" || it == "app_lock_allow_screenshots" })
        assertTrue(keys("battery").none { it == "always_on_sync" })
        assertTrue(keys("open the app").none { it == "start_view" })
        assertTrue("shown by default", search("colours").any { it.entry.key == "dynamic_color" })
    }

    @Test
    fun twoAccountsWithOneNameAreToldApartByAddress() {
        val named =
            searchAccountNames(
                listOf(
                    Triple(1L, "Alex", "alex@example.org"),
                    Triple(2L, "Alex", "alex@example.net"),
                    Triple(3L, " ", "c@example.com"),
                    Triple(4L, "Dana", "dana@example.org"),
                ),
            )
        assertEquals(listOf("alex@example.org", "alex@example.net", "c@example.com", "Dana"), named.map { it.name })
    }

    @Test
    fun theScreenSaysWhenNothingMatchesAndReadsEachResultWithItsPlace() {
        val results = search("signature")
        compose.setContent {
            MailcraneTheme {
                SettingsSearchContent(SettingsSearchState("signature", results, loaded = true), {}, { _, _, _ -> }, {})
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
            MailcraneTheme {
                SettingsSearchContent(
                    SettingsSearchState("zzz", emptyList(), loaded = true),
                    {},
                    { _, _, _ -> },
                    {},
                )
            }
        }
        compose.onNodeWithText("No settings match").assertExists()
    }

    @Test
    fun noMatchesWaitsForTheAccounts() {
        // #816 review: an account-only query mustn't flash "No settings match" before the accounts are read.
        compose.setContent {
            MailcraneTheme { SettingsSearchContent(SettingsSearchState("signature"), {}, { _, _, _ -> }, {}) }
        }
        compose.onAllNodesWithText("No settings match").assertCountEquals(0)
    }
}
