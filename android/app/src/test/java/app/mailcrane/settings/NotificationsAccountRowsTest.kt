package app.mailcrane.settings

import android.app.Application
import android.app.NotificationManager
import android.content.Intent
import android.provider.Settings
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.core.AccountSummary
import app.mailcrane.notify.MailNotifier
import app.mailcrane.settings.groups.GroupSections
import app.mailcrane.settings.groups.GroupSettings
import app.mailcrane.settings.groups.PER_ACCOUNT_NOTIFICATIONS_TAG
import app.mailcrane.settings.groups.SettingsGroupScreen
import app.mailcrane.settings.groups.accountNotificationsTag
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * Settings › Notifications lists each account's sound and vibration (#1503): one row per account, in the account
 * list's order, each opening that account's own notification channel in the phone's settings.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class NotificationsAccountRowsTest {
    @get:Rule
    val compose = createComposeRule()

    private val app: Application = ApplicationProvider.getApplicationContext()

    private val ann = AccountSummary(7, "ann@example.org", "Ann")
    private val bob = AccountSummary(9, "bob@example.net", "Bob")

    private fun show(accounts: List<AccountSummary>) =
        compose.setContent {
            MailcraneTheme {
                SettingsGroupScreen(
                    SettingsScreenId.Notifications,
                    GroupSettings(),
                    GroupSections(accounts = accounts, notifications = { Text("notifications") }),
                    onBack = {},
                )
            }
        }

    private fun row(account: AccountSummary) = compose.onNodeWithTag(accountNotificationsTag(account.id))

    private fun top(tag: String): Float {
        val node = compose.onNodeWithTag(tag).fetchSemanticsNode()
        return node.positionInRoot.y
    }

    /** The intent the app last started, as Android would get it. */
    private fun started(): Intent = shadowOf(app).nextStartedActivity ?: error("nothing started")

    @Test
    fun twoAccountsShowTwoRowsUnderTheHeaderInTheListsOrder() {
        // Bob first: the order is the account list's, not the ids'.
        show(listOf(bob, ann))
        compose
            .onNodeWithTag(PER_ACCOUNT_NOTIFICATIONS_TAG)
            .assert(hasText("Sound and vibration for each account"))
            .assert(SemanticsMatcher.keyIsDefined(SemanticsProperties.Heading))
        compose.onAllNodes(hasTestTagPrefix("notifications-account-")).assertCountEquals(2)
        row(bob).assert(hasText("Bob")).assert(hasText("bob@example.net"))
        row(ann).assert(hasText("Ann")).assert(hasText("ann@example.org"))
        val header = top(PER_ACCOUNT_NOTIFICATIONS_TAG)
        val first = top(accountNotificationsTag(bob.id))
        val second = top(accountNotificationsTag(ann.id))
        assertTrue("header above the rows", header < first)
        assertTrue("in the list's order", first < second)
    }

    @Test
    fun aRowOpensThatAccountsChannelAndNeverTheOthers() {
        show(listOf(ann, bob))
        row(bob).performClick()
        val intent = started()
        assertEquals(Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS, intent.action)
        assertEquals(MailNotifier.channelId(bob.id), intent.getStringExtra(Settings.EXTRA_CHANNEL_ID))
        assertEquals(app.packageName, intent.getStringExtra(Settings.EXTRA_APP_PACKAGE))
        assertNull("one tap, one page", shadowOf(app).nextStartedActivity)
        row(ann).performClick()
        assertEquals(MailNotifier.channelId(ann.id), started().getStringExtra(Settings.EXTRA_CHANNEL_ID))
    }

    @Test
    fun anAccountWithNoNotificationYetGetsItsChannelBeforeItOpens() {
        val manager = app.getSystemService(NotificationManager::class.java)
        assertNull("no channel before the tap", manager.getNotificationChannel(MailNotifier.channelId(ann.id)))
        show(listOf(ann))
        row(ann).performClick()
        assertEquals(MailNotifier.channelId(ann.id), started().getStringExtra(Settings.EXTRA_CHANNEL_ID))
        assertNotNull("the page has a channel to show", manager.getNotificationChannel(MailNotifier.channelId(ann.id)))
    }

    @Test
    fun withNoAccountAPlainLineSaysWhereTheyWillBe() {
        show(emptyList())
        compose
            .onNodeWithTag(PER_ACCOUNT_NOTIFICATIONS_TAG)
            .assert(hasText("once you add an account", substring = true))
            .assert(hasClickAction().not())
        compose.onAllNodes(hasTestTagPrefix("notifications-account-")).assertCountEquals(0)
    }

    @Test
    fun eachRowIsOneTalkBackStopNamingTheAccountAndWhatItOpens() {
        show(listOf(ann, bob))
        for (account in listOf(ann, bob)) {
            val node = row(account).assertHeightIsAtLeast(48.dp).fetchSemanticsNode()
            // The merged node carries the name and address: one stop, not one per line.
            val texts = node.config[SemanticsProperties.Text].map { it.text }
            assertEquals(listOf(account.displayName, account.email), texts)
            assertEquals("open notification sound and vibration", node.config[SemanticsActions.OnClick].label)
        }
    }

    @Test
    fun twoAccountsWithOneNameAreToldApartByTheirAddress() {
        val work = AccountSummary(11, "ann@example.com", "Ann")
        show(listOf(ann, work))
        row(ann).assert(hasText("Ann")).assert(hasText("ann@example.org"))
        row(work).assert(hasText("Ann")).assert(hasText("ann@example.com"))
    }

    @Test
    fun aLongNameOrAddressStaysOnOneLine() {
        val long = AccountSummary(12, "a".repeat(120) + "@example.org", "Ann " + "Longname ".repeat(20))
        show(listOf(ann, long))
        val short = row(ann).fetchSemanticsNode().size.height
        assertEquals("ellipsis, not wrapping", short, row(long).fetchSemanticsNode().size.height)
    }

    @Test
    fun anAccountRemovedWhileOpenLosesItsRow() {
        var accounts by mutableStateOf(listOf(ann, bob))
        compose.setContent {
            MailcraneTheme {
                SettingsGroupScreen(
                    SettingsScreenId.Notifications,
                    GroupSettings(),
                    GroupSections(accounts = accounts),
                    onBack = {},
                )
            }
        }
        row(bob).assertExists()
        accounts = listOf(ann)
        compose.waitForIdle()
        row(bob).assertDoesNotExist()
        compose.onAllNodes(hasTestTagPrefix("notifications-account-")).assertCountEquals(1)
    }

    private fun hasTestTagPrefix(prefix: String) =
        SemanticsMatcher("test tag starts with $prefix") { node ->
            SemanticsProperties.TestTag in node.config && node.config[SemanticsProperties.TestTag].startsWith(prefix)
        }
}
