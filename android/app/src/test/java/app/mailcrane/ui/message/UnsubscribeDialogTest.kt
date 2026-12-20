package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.core.LinkCheck
import app.mailcrane.core.LinkWarning
import app.mailcrane.core.UnsubscribeInfo
import app.mailcrane.core.UnsubscribeMailto
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class UnsubscribeDialogTest {
    @get:Rule
    val compose = createComposeRule()

    private val info =
        UnsubscribeInfo(
            sender = "news@example.net",
            oneClick = true,
            mailto = UnsubscribeMailto("unsub@example.net", null, null),
            webUrl = "https://lists.example.net/u/1",
        )

    /** What the core's check_link answers for a plain https URL: its host, no warning. */
    private val plainCheck: (String) -> LinkCheck = { url ->
        LinkCheck(url.substringAfter("://").substringBefore('/'), "", false, emptyList())
    }

    private fun showWeb(
        url: String,
        method: UnsubscribeMethod = UnsubscribeMethod.WEB,
        check: (String) -> LinkCheck,
    ) = compose.setContent {
        MailcraneTheme {
            UnsubscribeDialog(info.copy(webUrl = url), method, onConfirm = {}, onDismiss = {}, linkCheck = check)
        }
    }

    @Test
    fun nothingHappensUntilTheUserConfirms() {
        var confirmed = 0
        compose.setContent {
            MailcraneTheme {
                UnsubscribeAction(info, busy = false, onConfirm = { confirmed++ }, linkCheck = plainCheck)
            }
        }
        compose.onNodeWithText("Unsubscribe").performClick()
        compose.onNodeWithText("Unsubscribe from \u2068news@example.net\u2069?").assertIsDisplayed()
        compose.onNodeWithText("lists.example.net", substring = true).assertIsDisplayed()
        assertEquals(0, confirmed)
        compose.onNodeWithText("Cancel").performClick()
        assertEquals(0, confirmed)
        compose.onNodeWithText("Unsubscribe").performClick()
        compose
            .onAllNodesWithText("Unsubscribe")
            .fetchSemanticsNodes()
            .size
            .let { assertEquals(2, it) }
        compose.onAllNodesWithText("Unsubscribe")[1].performClick()
        assertEquals(1, confirmed)
    }

    @Test
    fun theDialogSaysWhichWayIsUsed() {
        compose.setContent {
            MailcraneTheme {
                UnsubscribeDialog(info.copy(oneClick = false), UnsubscribeMethod.EMAIL, onConfirm = {}, onDismiss = {})
            }
        }
        compose
            .onNodeWithText("prepare an email to \u2066unsub@example.net\u2069", substring = true)
            .assertIsDisplayed()
    }

    @Test
    fun theWebWayNamesTheSite() {
        compose.setContent {
            MailcraneTheme {
                UnsubscribeDialog(info, UnsubscribeMethod.WEB, onConfirm = {}, onDismiss = {}, linkCheck = plainCheck)
            }
        }
        compose
            .onNodeWithText("opens \u2066lists.example.net\u2069 in your browser", substring = true)
            .assertIsDisplayed()
    }

    // #2582: the page is named by the core's display host, not Uri.parse's raw Unicode authority, with its warnings.
    // The punycode is RFC 3492 of the label "example\u2044login", worked out outside this code; the core's own test
    // (links/check/tests.rs) checks that check_link gives it.
    private val lookalikeUrl = "https://bank.example\u2044login.evil.example/u"
    private val lookalikeHost = "bank.xn--examplelogin-xk0g.evil.example"
    private val asked = mutableListOf<String>()
    private val lookalikeCheck: (String) -> LinkCheck = { url ->
        asked += url
        LinkCheck(lookalikeHost, lookalikeHost, false, listOf(LinkWarning.MixedScript))
    }

    private fun assertLookalikeNamed(method: UnsubscribeMethod) {
        showWeb(lookalikeUrl, method, lookalikeCheck)
        compose.onNodeWithText("\u2066$lookalikeHost\u2069", substring = true).assertIsDisplayed()
        compose.onNodeWithText("The address mixes alphabets", substring = true).assertIsDisplayed()
        compose.onAllNodesWithText("bank.example\u2044login", substring = true).assertCountEquals(0)
        assertEquals(listOf(lookalikeUrl), asked)
    }

    @Test
    fun theWebWayNamesASlashLookalikeInPunycodeWithTheWarning() = assertLookalikeNamed(UnsubscribeMethod.WEB)

    @Test
    fun theOneClickWayNamesASlashLookalikeInPunycodeWithTheWarning() = assertLookalikeNamed(UnsubscribeMethod.ONE_CLICK)

    @Test
    fun aPlainHostIsNamedWithNoWarning() {
        showWeb("https://news.example.org/u", check = plainCheck)
        compose
            .onNodeWithText("opens \u2066news.example.org\u2069 in your browser", substring = true)
            .assertIsDisplayed()
        compose.onAllNodesWithText("The address", substring = true).assertCountEquals(0)
    }

    @Test
    fun aRealIdnHostIsNamedAsTheCoreShowsIt() {
        showWeb("https://b\u00fccher.example/u") {
            LinkCheck("b\u00fccher.example", "xn--bcher-kva.example", false, emptyList())
        }
        compose
            .onNodeWithText("opens \u2066b\u00fccher.example\u2069 in your browser", substring = true)
            .assertIsDisplayed()
        compose.onAllNodesWithText("The address", substring = true).assertCountEquals(0)
    }

    private fun assertNoHostShown(url: String) {
        showWeb(url, UnsubscribeMethod.ONE_CLICK) { LinkCheck("", "", false, listOf(LinkWarning.UnsupportedScheme)) }
        compose.onNodeWithText("This is not a web link", substring = true).assertIsDisplayed()
        // Nothing to confirm: the page can't be opened (#2582 self-review).
        compose.onAllNodesWithText("Unsubscribe").assertCountEquals(0)
    }

    @Test
    fun aUrlTheCoreCantNameIsNotNamedAsASite() {
        // Not "This opens bank.example／login… in your browser" above "it can't be opened" (#2582 review).
        val url = "https://bank.example\uFF0Flogin.evil.example/u"
        showWeb(url, UnsubscribeMethod.WEB) { LinkCheck("", "", false, listOf(LinkWarning.UnsupportedScheme)) }
        compose.onNodeWithText("This is not a web link", substring = true).assertIsDisplayed()
        compose.onAllNodesWithText("in your browser", substring = true).assertCountEquals(0)
        compose.onAllNodesWithText("bank.example", substring = true).assertCountEquals(0)
    }

    @Test
    fun anEmptyUrlDoesNotCrash() = assertNoHostShown("")

    @Test
    fun aUrlWithNoHostDoesNotCrash() = assertNoHostShown("https:///x")
}
