package app.mailcrane.settings

import android.app.Application
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import app.mailcrane.core.AccountProtocol
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.ConnectionSecurity
import app.mailcrane.core.ServerConfig
import app.mailcrane.core.SettingsFailure
import app.mailcrane.core.SignInKind
import app.mailcrane.settings.groups.Highlightable
import app.mailcrane.settings.groups.LocalSettingsHighlight
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Each account's page as an entity screen (#775): its status line, its rows in order, and its read-only servers. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class AccountPageStructureTest {
    @get:Rule
    val compose = createComposeRule()

    private val account = AccountSummary(7, "ann@example.com", "Ann")

    private fun showRows(
        account: AccountSummary = this.account,
        state: AccountPageState = AccountPageState(details = IMAP_DETAILS, ruleCount = 2),
        opened: MutableList<AccountSubPage> = mutableListOf(),
        shown: MutableList<String> = mutableListOf(),
    ) = compose.setContent {
        MailcraneTheme {
            // Scrolling, as on the page: the rows are taller than the test screen.
            Column(Modifier.verticalScroll(rememberScrollState())) {
                AccountRowsContent(
                    account = account,
                    state = state,
                    onNotifications = { shown += "notifications" },
                    onOpen = { opened += it },
                    signInAgain = { Text("SIGN-IN-AGAIN-FLOW") },
                    yourName = { Text("YOUR-NAME") },
                    signature = { Text("SIGNATURE") },
                    sentCopies = { Text("SENT-COPIES") },
                    readReceipts = { Text("READ-RECEIPTS") },
                    colour = { Text("COLOUR") },
                    onUpdatePassword = { shown += "update-password" },
                    trustedImages = { Text("TRUSTED-IMAGES") },
                )
            }
        }
    }

    @Test
    fun aSearchedAccountSettingIsHighlightedOnTheAccountsPage() {
        // #881: each account-wide registry entry but Rules (which opens its own page) and the authentication
        // server name (on Server settings since #1284) is one highlighted row.
        var key by mutableStateOf<String?>(null)
        compose.setContent {
            MailcraneTheme {
                CompositionLocalProvider(LocalSettingsHighlight provides key) {
                    Column(Modifier.verticalScroll(rememberScrollState())) {
                        AccountRowsContent(
                            account = account,
                            state = AccountPageState(details = IMAP_DETAILS, ruleCount = 2),
                            onNotifications = {},
                            onOpen = {},
                            signInAgain = { Text("SIGN-IN-AGAIN-FLOW") },
                            yourName = { Text("YOUR-NAME") },
                            signature = { Text("SIGNATURE") },
                            sentCopies = { Text("SENT-COPIES") },
                            readReceipts = { Text("READ-RECEIPTS") },
                            colour = { Text("COLOUR") },
                            trustedImages = { Text("TRUSTED-IMAGES") },
                            encryption = { Text("ENCRYPTION") },
                        )
                    }
                }
            }
        }
        val onThePage =
            settingsRegistry
                .filter {
                    it.scope == SettingScope.Account &&
                        it.key !in
                        setOf(
                            "rules",
                            AUTHSERV_KEY,
                        )
                }.map { it.key }
        assertEquals(
            listOf(
                "display_name",
                "signature",
                "save_sent",
                "read_receipts",
                "account_color",
                PGP_PREFER_ENCRYPT_KEY,
                PGP_SCREEN_LOCK_KEY,
                TRUSTED_IMAGES_KEY,
                "sign_in",
            ),
            onThePage,
        )
        val shownAs =
            mapOf(
                "display_name" to "YOUR-NAME",
                "signature" to "SIGNATURE",
                "save_sent" to "SENT-COPIES",
                "read_receipts" to "READ-RECEIPTS",
                "account_color" to "COLOUR",
                // #529: both OpenPGP switches are one section, shown only with the crypto flag on.
                PGP_PREFER_ENCRYPT_KEY to "ENCRYPTION",
                PGP_SCREEN_LOCK_KEY to "ENCRYPTION",
                TRUSTED_IMAGES_KEY to "TRUSTED-IMAGES",
                "sign_in" to "Signs in with a password",
            )
        for (each in onThePage) {
            key = each
            compose.waitForIdle()
            compose.onAllNodesWithTag("settings-highlight").assertCountEquals(1)
            compose
                .onNodeWithTag("settings-highlight")
                .assert(hasAnyDescendant(hasText(shownAs.getValue(each))))
        }
    }

    /** The y position of the node with [text], to check the order. */
    private fun top(text: String): Float {
        val node = compose.onNodeWithText(text).fetchSemanticsNode()
        return node.positionInRoot.y
    }

    @Test
    fun theRowsComeInTheOrderOf1284() {
        showRows()
        val order =
            listOf(
                "IMAP · Signed in",
                "Sign-in",
                "YOUR-NAME",
                "SIGNATURE",
                "Notifications",
                "SENT-COPIES",
                // #264: below Sent copies.
                "READ-RECEIPTS",
                "COLOUR",
                "Rules",
                "Server settings",
                // #555: after the rows, the list of senders whose images load without asking.
                "TRUSTED-IMAGES",
            )
        val tops = order.map(::top)
        assertEquals(order, order.sortedBy { tops[order.indexOf(it)] })
    }

    @Test
    fun theAuthenticationServerNameIsOnServerSettingsAndSearchOpensIt() {
        // #1284: Search opens Server settings for it, where it is highlighted below the servers.
        assertEquals(AccountSubPage.SERVER, subPageFor(AUTHSERV_KEY))
        assertEquals(AccountSubPage.RULES, subPageFor("rules"))
        assertEquals(AccountSubPage.SIGNATURE, subPageFor(SIGNATURE_KEY))
        assertEquals(null, subPageFor(DISPLAY_NAME_KEY))
        assertEquals(null, subPageFor(null))
        compose.setContent {
            MailcraneTheme {
                CompositionLocalProvider(LocalSettingsHighlight provides AUTHSERV_KEY) {
                    ServerSettingsView(
                        details = IMAP_DETAILS,
                        failed = false,
                        onBack = {},
                        advanced = { Highlightable(listOf(AUTHSERV_KEY)) { Text("ADVANCED") } },
                    )
                }
            }
        }
        compose.onNodeWithText("ADVANCED").performScrollTo().assertIsDisplayed()
        compose.onAllNodesWithTag("settings-highlight").assertCountEquals(1)
        compose.onNodeWithTag("settings-highlight").assert(hasAnyDescendant(hasText("ADVANCED")))
        assertTrue("below the servers", top("STARTTLS") < top("ADVANCED"))
    }

    /** #1777 review: Search opens the Signature page directly, so a failed read is said rather than a blank page. */
    @Test
    fun anUnreadableSignatureSaysSoOnItsPage() {
        val core = FakeSettings().apply { readFailure = SettingsFailure.Storage() }
        val viewModel = AccountSettingsViewModel(core, 7)
        compose.setContent { MailcraneTheme { SignatureSection(7, viewModel = viewModel) } }
        compose.onNodeWithText("Couldn’t read this account’s signature.").assertIsDisplayed()
    }

    @Test
    fun theAuthenticationServerNameIsHiddenWhileTheServersAreEdited() {
        compose.setContent {
            MailcraneTheme {
                ServerSettingsView(
                    details = IMAP_DETAILS,
                    failed = false,
                    onBack = {},
                    edit = ServerEditState(original = IMAP_DETAILS, editing = true),
                    advanced = { Text("ADVANCED") },
                )
            }
        }
        compose.onNodeWithTag("server-settings").assertExists()
        compose.onAllNodesWithText("ADVANCED").assertCountEquals(0)
    }

    @Test
    fun theRulesRowCountsAndOpensThisAccountsRules() {
        val opened = mutableListOf<AccountSubPage>()
        showRows(opened = opened)
        compose
            .onNodeWithText("2 rules")
            .performScrollTo()
            .assertIsDisplayed()
            .performClick()
        compose.onNodeWithTag("account-server").performScrollTo().performClick()
        assertEquals(listOf(AccountSubPage.RULES, AccountSubPage.SERVER), opened)
    }

    @Test
    fun anExpiredSignInSaysSoAndOffersTheSignInAgainFlow() {
        showRows(account = account.copy(needsSignIn = true), state = AccountPageState(details = OAUTH_DETAILS))
        compose.onNodeWithText("IMAP · Sign in again").assertIsDisplayed()
        compose.onNodeWithText("SIGN-IN-AGAIN-FLOW").assertIsDisplayed()
    }

    @Test
    fun aPasswordAccountCanUpdateItsPassword() {
        // #766 part 3: no longer disabled; it opens Update password.
        val shown = mutableListOf<String>()
        showRows(shown = shown)
        compose.onNodeWithText("Signs in with a password").assertIsDisplayed()
        compose
            .onNodeWithTag("account-update-password")
            .assert(SemanticsMatcher.keyNotDefined(SemanticsProperties.Disabled))
            .performClick()
        assertEquals(listOf("update-password"), shown)
        compose.onAllNodesWithText("SIGN-IN-AGAIN-FLOW").assertCountEquals(0)
    }

    @Test
    fun anOauthAccountSaysHowItSignsIn() {
        showRows(state = AccountPageState(details = OAUTH_DETAILS))
        compose.onNodeWithText("Signs in with Google").assertIsDisplayed()
        compose.onAllNodesWithText("Update password").assertCountEquals(0)
    }

    @Test
    fun aTokenAccountSaysItSignsInWithAnAppTokenAndCanChangeIt() {
        // #1854: a JMAP account that signs in with an app token says so, never "a password".
        val shown = mutableListOf<String>()
        showRows(shown = shown, state = AccountPageState(details = TOKEN_DETAILS))
        compose.onNodeWithText("Signs in with an app token").assertIsDisplayed()
        compose.onAllNodesWithText("Signs in with a password").assertCountEquals(0)
        compose.onNodeWithTag("account-update-password").performClick()
        assertEquals(listOf("update-password"), shown)
    }

    @Test
    fun onlyATokenAccountMentionsAnAppToken() {
        // #1854: an IMAP or OAuth account never shows the token line.
        showRows(state = AccountPageState(details = IMAP_DETAILS))
        compose.onAllNodesWithText("Signs in with an app token").assertCountEquals(0)
    }

    @Test
    fun theServerViewShowsEachServerAndNothingEditable() {
        compose.setContent {
            MailcraneTheme { ServerSettingsView(details = IMAP_DETAILS, failed = false, onBack = {}) }
        }
        compose.onNodeWithText("Incoming mail (IMAP)").assertIsDisplayed()
        compose.onNodeWithText("imap.example.com").assertIsDisplayed()
        compose.onNodeWithText("993").assertIsDisplayed()
        compose.onNodeWithText("SSL/TLS").assertIsDisplayed()
        compose.onNodeWithText("Outgoing mail (SMTP)").performScrollTo()
        compose.onNodeWithText("smtp.example.com").performScrollTo()
        compose.onNodeWithText("587").performScrollTo()
        compose.onNodeWithText("STARTTLS").performScrollTo()
        compose.onAllNodesWithText("ann@example.com").assertCountEquals(2)
        // Read-only (D6): no field to type in.
        compose.onAllNodes(hasSetTextAction()).assertCountEquals(0)
    }

    @Test
    fun aJmapAccountShowsOneServer() {
        val jmap =
            OAUTH_DETAILS.copy(
                protocol = AccountProtocol.JMAP,
                incoming = ServerConfig("jmap.example.com", 443u, ConnectionSecurity.TLS),
                outgoing = null,
            )
        compose.setContent { MailcraneTheme { ServerSettingsView(details = jmap, failed = false, onBack = {}) } }
        compose.onNodeWithText("Mail server (JMAP)").assertIsDisplayed()
        compose.onAllNodesWithText("Outgoing mail (SMTP)").assertCountEquals(0)
    }

    @Test
    fun unreadableServerSettingsAreSaid() {
        compose.setContent { MailcraneTheme { ServerSettingsView(details = null, failed = true, onBack = {}) } }
        compose.onNode(hasText("Couldn’t read this account’s server settings.")).assertIsDisplayed()
    }

    private companion object {
        val OAUTH_DETAILS = IMAP_DETAILS.copy(signIn = SignInKind.OAUTH)
        val TOKEN_DETAILS =
            IMAP_DETAILS.copy(
                protocol = AccountProtocol.JMAP,
                signIn = SignInKind.TOKEN,
                incoming = ServerConfig("api.example.com", 443u, ConnectionSecurity.TLS),
                outgoing = null,
            )
    }
}
