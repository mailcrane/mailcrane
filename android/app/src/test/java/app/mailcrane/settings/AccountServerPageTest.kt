package app.mailcrane.settings

import android.app.Application
import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import app.mailcrane.core.AccountDetails
import app.mailcrane.core.AccountDetailsCore
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.ConnectionSecurity
import app.mailcrane.core.MailServer
import app.mailcrane.core.RuleInfo
import app.mailcrane.core.RuleInput
import app.mailcrane.core.RulesCore
import app.mailcrane.settings.groups.Highlightable
import app.mailcrane.settings.groups.LocalGroupScroll
import app.mailcrane.settings.groups.LocalSettingsHighlight
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

private class ServerPageDetails : AccountDetailsCore {
    var reads = 0

    override suspend fun accountDetails(accountId: Long): AccountDetails {
        reads++
        return IMAP_DETAILS
    }

    override suspend fun unsentCount(accountId: Long) = 0

    override fun defaultPort(
        protocol: MailServer,
        security: ConnectionSecurity,
    ) = 993
}

private class NoRules : RulesCore {
    override suspend fun listRules(): List<RuleInfo> = emptyList()

    override suspend fun saveRule(
        id: Long?,
        rule: RuleInput,
    ): Long = 0L

    override suspend fun deleteRule(id: Long) = Unit

    override suspend fun setRuleEnabled(
        id: Long,
        enabled: Boolean,
    ) = Unit

    override suspend fun moveRule(
        id: Long,
        index: Int,
    ) = Unit
}

/** Server settings opened from Search (#1777 review): the servers load, and the lit field stays in view. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class AccountServerPageTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun openedFromSearchItLoadsTheServersItself() {
        val details = ServerPageDetails()
        // Search opens the page straight away: nothing has read the account yet.
        val page = AccountPageViewModel(details, NoRules(), 7)
        val editor = ServerEditViewModel(details, { _, _, _, _ -> }, 7)
        compose.setContent {
            MailcraneTheme {
                AccountServerPageContent(
                    pageViewModel = page,
                    editor = editor,
                    highlight = AUTHSERV_KEY,
                    onLeave = {},
                    advanced = { Highlightable(listOf(AUTHSERV_KEY)) { Text("ADVANCED") } },
                )
            }
        }
        // The servers loaded. Search's highlight has scrolled the list down to the lit row, so the
        // host is above the view, and is scrolled back to.
        compose.onNodeWithText("imap.example.com").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("server-edit").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("settings-highlight").performScrollTo().assertIsDisplayed()
        assertEquals(1, details.reads)
    }

    @Test
    fun theFieldBelowTheServersKnowsTheListsScroll() {
        // Highlightable keeps a lit row in view through it, as on the other settings pages.
        var scroll: Any? = null
        compose.setContent {
            MailcraneTheme {
                ServerSettingsView(
                    details = IMAP_DETAILS,
                    failed = false,
                    onBack = {},
                    advanced = { scroll = LocalGroupScroll.current },
                )
            }
        }
        compose.waitForIdle()
        assertEquals(true, scroll != null)
    }

    @Test
    fun searchsHighlightIsForTheFirstOpeningOnly() {
        val shown = mutableListOf<String?>()
        compose.setContent {
            MailcraneTheme {
                AccountSettingsPage(
                    account = AccountSummary(7, "ann@example.com", "Ann"),
                    onBack = {},
                    onRemove = {},
                    highlight = AUTHSERV_KEY,
                    sections = { Button(onClick = { open(AccountSubPage.SERVER) }) { Text("OPEN-SERVER") } },
                    removeWarning = { null },
                    serverPage = { highlight, leave ->
                        shown += highlight
                        CompositionLocalProvider(LocalSettingsHighlight provides highlight) {
                            Highlightable(listOf(AUTHSERV_KEY)) {
                                Button(onClick = leave) { Text("LEAVE-SERVER") }
                            }
                        }
                    },
                )
            }
        }
        compose.onAllNodesWithTag("settings-highlight").assertCountEquals(1)
        compose.onNodeWithText("LEAVE-SERVER").performClick()
        compose.onNodeWithText("OPEN-SERVER").performScrollTo().performClick()
        compose.onNodeWithText("LEAVE-SERVER").assertIsDisplayed()
        compose.onAllNodesWithTag("settings-highlight").assertCountEquals(0)
        assertEquals(AUTHSERV_KEY, shown.first())
        assertEquals(null, shown.last())
    }
}
