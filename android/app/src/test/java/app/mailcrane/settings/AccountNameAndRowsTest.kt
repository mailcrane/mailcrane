package app.mailcrane.settings

import android.app.Application
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.SettingsFailure
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #1284's Your name row and dialog, and #1283's rule that a row opening a screen, and only such a row, has a chevron. */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class AccountNameAndRowsTest {
    @get:Rule
    val compose = createComposeRule()

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    private val account = AccountSummary(7, "ann@example.org", "Ann")

    private fun showName(
        core: FakeSettings,
        account: AccountSummary = this.account,
        jmap: Boolean = false,
        viewModel: AccountSettingsViewModel = AccountSettingsViewModel(core, account.id),
        onChanged: () -> Unit = {},
    ) = compose.setContent {
        MailcraneTheme {
            DisplayNameSection(account, onChanged, jmap = jmap, viewModel = viewModel)
        }
    }

    @Test
    fun theNameIsEditedInADialogAndSaved() {
        val core = FakeSettings()
        var changed = 0
        showName(core, onChanged = { changed++ })
        compose.onNodeWithTag("account-name").assert(hasText("Ann"))
        compose.onNodeWithTag("account-name").performClick()
        compose.onNodeWithText("People see this name", substring = true).assertIsDisplayed()
        compose.onNodeWithTag("account-name-field").performTextReplacement("  Ann Example  ")
        compose.onNodeWithTag("account-name-save").performClick()
        compose.waitForIdle()
        assertEquals("Ann Example", core.displayName)
        assertEquals(1, changed)
        // The dialog is closed and the row says the saved name before the account reloads.
        compose.onAllNodesWithTag("account-name-field").assertCountEquals(0)
        compose.onNodeWithTag("account-name").assert(hasText("Ann Example"))
    }

    @Test
    fun aRefusedNameKeepsTheDialogOpenAndSaysWhy() {
        val core = FakeSettings()
        showName(core)
        compose.onNodeWithTag("account-name").performClick()
        compose.onNodeWithTag("account-name-field").performTextReplacement("Ann\tExample")
        compose.onNodeWithTag("account-name-save").performClick()
        compose.onNodeWithText(REFUSED).assertIsDisplayed()
        compose.onNodeWithTag("account-name-field").assertIsDisplayed()
        assertEquals("Ann", core.displayName)
        // Editing again clears the message.
        compose.onNodeWithTag("account-name-field").performTextReplacement("Ann Example")
        compose
            .onAllNodesWithText(REFUSED)
            .assertCountEquals(0)
    }

    @Test
    fun cancelChangesNothing() {
        val core = FakeSettings()
        showName(core)
        compose.onNodeWithTag("account-name").performClick()
        compose.onNodeWithTag("account-name-field").performTextReplacement("Someone else")
        compose.onNodeWithText("Cancel").performClick()
        compose.onAllNodesWithTag("account-name-field").assertCountEquals(0)
        assertEquals(emptyList<Long>(), core.namesSavedFor)
    }

    @Test
    fun anUnchangedNameClosesWithoutSaving() {
        val core = FakeSettings()
        showName(core)
        compose.onNodeWithTag("account-name").performClick()
        compose.onNodeWithTag("account-name-field").performTextReplacement(" Ann ")
        compose.onNodeWithTag("account-name-save").performClick()
        compose.onAllNodesWithTag("account-name-field").assertCountEquals(0)
        // Nothing reached the core, so a name stored before the length limit can't be refused here.
        assertEquals(emptyList<Long>(), core.namesSavedFor)
    }

    @Test
    fun aRefusalFromEarlierIsGoneWhenTheDialogOpensAgain() {
        val core = FakeSettings()
        val viewModel = AccountSettingsViewModel(core, account.id)
        // A refusal that came back after its dialog was cancelled.
        viewModel.saveDisplayName("Ann\tB")
        assertEquals(NameError.INVALID_CHARACTERS, viewModel.state.value.nameError)
        showName(core, viewModel = viewModel)
        compose.onNodeWithTag("account-name").performClick()
        compose
            .onAllNodesWithText(REFUSED)
            .assertCountEquals(0)
    }

    /**
     * #1777 self-review: a dialog opened while the last save ran shows the saved name once it lands, so Save
     * without an edit can't put the old name back.
     */
    @Test
    fun aDialogOpenedDuringASaveShowsTheSavedNameOnceItLands() {
        val core = FakeSettings()
        val viewModel = AccountSettingsViewModel(core, account.id)
        showName(core, viewModel = viewModel)
        compose.onNodeWithTag("account-name").performClick()
        compose.onNodeWithTag("account-name-field").performTextReplacement("Ann B")
        core.nameGate = CompletableDeferred()
        compose.onNodeWithTag("account-name-save").performClick()
        compose.onNodeWithText("Cancel").performClick()
        compose.onNodeWithTag("account-name").performClick()
        compose.onNodeWithTag("account-name-field").assert(hasText("Ann"))
        compose.runOnIdle { core.nameGate?.complete(Unit) }
        compose.waitForIdle()
        compose.onNodeWithTag("account-name-field").assert(hasText("Ann B"))
        compose.onNodeWithTag("account-name-save").performClick()
        compose.waitForIdle()
        assertEquals("Ann B", core.displayName)
        assertEquals(listOf(account.id), core.namesSavedFor)
    }

    @Test
    fun onAJmapAccountTheDialogSaysAServerNameWins() {
        showName(FakeSettings(), jmap = true)
        compose.onNodeWithTag("account-name").performClick()
        compose.onNodeWithTag("account-name-jmap").assertIsDisplayed()
    }

    @Test
    fun anImapAccountHasNoJmapNote() {
        showName(FakeSettings())
        compose.onNodeWithTag("account-name").performClick()
        compose.onAllNodesWithTag("account-name-jmap").assertCountEquals(0)
    }

    @Test
    fun anUnreadableSignatureHasNoRow() {
        val core = FakeSettings().apply { readFailure = SettingsFailure.Storage() }
        val viewModel = AccountSettingsViewModel(core, account.id)
        compose.setContent {
            MailcraneTheme {
                SignatureRow(account.id, onOpen = {}, viewModel = viewModel)
            }
        }
        compose.onAllNodesWithTag("account-signature").assertCountEquals(0)
    }

    @Test
    fun anAccountWithoutANameSaysNotSet() {
        showName(FakeSettings(), account = account.copy(displayName = ""))
        compose.onNodeWithTag("account-name").assert(hasText("Not set"))
    }

    @Test
    fun onlyRowsThatOpenAScreenHaveAChevron() {
        var opened = 0
        compose.setContent {
            MailcraneTheme {
                Column {
                    // Opens a dialog: no chevron.
                    DisplayNameRowContent(name = "Ann", onClick = {})
                    // Opens the signature's own screen.
                    SignatureRowContent(enabled = false, onOpen = { opened++ })
                }
            }
        }
        compose.onAllNodesWithTag(CHEVRON_TAG, useUnmergedTree = true).assertCountEquals(1)
        compose
            .onNode(hasTestTag("account-signature"))
            .assert(hasText("Off"))
            .performClick()
        assertEquals(1, opened)
        compose
            .onNodeWithTag("account-name", useUnmergedTree = true)
            .assert(hasAnyDescendant(hasTestTag(CHEVRON_TAG)).not())
    }

    /**
     * #1775: a name stored before overrides were refused shows on the row and opens in the dialog without them, keeping
     * its LRM, and Save stores it clean instead of being refused for characters the user can't see. The characters are
     * escaped: raw, they would reorder this source line (Trojan Source).
     */
    @Test
    fun aStoredOverrideIsLeftOutOfTheRowAndDialogAndSaveStoresTheNameClean() {
        val core = FakeSettings()
        showName(core, account = account.copy(displayName = "Ann \u202Emoc\u2066 \u200E"))
        compose.onNodeWithTag("account-name").assert(hasText("Ann moc \u200E"))
        compose.onNodeWithTag("account-name").performClick()
        compose.onNodeWithTag("account-name-field").assert(hasText("Ann moc \u200E"))
        compose.onNodeWithTag("account-name-save").performClick()
        compose.waitForIdle()
        assertEquals("Ann moc \u200E", core.displayName)
        assertEquals(listOf(account.id), core.namesSavedFor)
        compose.onAllNodesWithText(REFUSED).assertCountEquals(0)
    }

    /** #1775 review: RLM and ALM in a name with no right-to-left letter go, as the core removes them from From. */
    @Test
    fun aStoredRightToLeftMarkGoesFromALatinName() {
        val core = FakeSettings()
        showName(core, account = account.copy(displayName = "\u200Fcom\u200F.\u061Cbank"))
        compose.onNodeWithTag("account-name").assert(hasText("com.bank"))
        compose.onNodeWithTag("account-name").performClick()
        compose.onNodeWithTag("account-name-field").assert(hasText("com.bank"))
    }

    /** A Hebrew name keeps its RLM: it orders the text the way the name is written. */
    @Test
    fun aRightToLeftNameKeepsItsMark() {
        val hebrew = "Dana \u05D3\u05E0\u05D4\u200F"
        val core = FakeSettings()
        showName(core, account = account.copy(displayName = hebrew))
        compose.onNodeWithTag("account-name").assert(hasText(hebrew))
        compose.onNodeWithTag("account-name").performClick()
        compose.onNodeWithTag("account-name-field").assert(hasText(hebrew))
    }

    /**
     * A stored name of only direction marks and spaces sends as no name (#1775 review), so it shows as "Not set", and
     * the account's title is its address, shown once.
     */
    @Test
    fun aNameOfOnlyMarksShowsAsNoName() {
        for (marks in listOf("\u200E", " \u200F ", "\u061C\u200E", "\u202E\u200F")) {
            val unnamed = account.copy(displayName = marks)
            assertEquals(marks, "ann@example.org", accountName(unnamed))
            assertFalse(marks, showsAddressApart(unnamed))
        }
        // A Latin name with RLM shows, and compares with the address, without it.
        val markedAddress = account.copy(displayName = "\u200Fann@example.org")
        assertEquals("ann@example.org", accountName(markedAddress))
        assertFalse(showsAddressApart(markedAddress))
        assertTrue(showsAddressApart(account))
        showName(FakeSettings(), account = account.copy(displayName = " \u200F\u200E "))
        compose.onNodeWithTag("account-name").assert(hasText("Not set"))
    }

    @Test
    fun aSignatureNotReadYetSaysNeitherOnNorOff() {
        compose.setContent { MailcraneTheme { SignatureRowContent(enabled = null, onOpen = {}) } }
        compose.onAllNodesWithText("On").assertCountEquals(0)
        compose.onAllNodesWithText("Off").assertCountEquals(0)
    }
}

/** The Your name refusal for a control or bidi override character (#1284, #1775). */
private const val REFUSED =
    "A name can’t have line breaks, tabs, other control characters or characters that reverse the text."
