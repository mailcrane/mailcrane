package app.mailcrane.ui

import android.app.Application
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Back from Add account opened in Settings lands in Settings, not on the mailbox (#1878): the home's saved
 * screens are kept while Add account replaces it, and only for the account shown.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class AccountHomeTest {
    @get:Rule
    val compose = createComposeRule()

    private var adding by mutableStateOf(false)
    private var account by mutableStateOf<Long?>(1L)

    /** Set by [show]: `MainActivity`'s success path, the shown account's state dropped as Add account closes. */
    private var accountAdded: () -> Unit = {}

    /** Not observed: the account a recreated app opens on, read only by the composition after a restore. */
    private var recreatedOn: Long? = null

    /** Not observed: the recreated app is still reading its accounts, so no account is shown yet. */
    private var recreatedLoading = false

    /** Bumped to recompose the host after a change to one of the unobserved fields above. */
    private var redraws by mutableIntStateOf(0)

    private fun show() {
        compose.setContent { Host() }
    }

    /** Mirrors `MainActivity.AppContent`: Add account replaces the home while it's open. */
    @Composable
    private fun Host() {
        // Read first, always: behind `?:` it isn't read while [recreatedOn] is set, so a switch wouldn't recompose.
        val shown = account
        // A recreated app's accounts model has no account until it has read them (`AccountsState.currentId`).
        // [redraws] is read here only so that bumping it recomposes the host.
        val known = redraws >= 0 && !recreatedLoading
        val id = if (known) recreatedOn ?: shown else null
        val states = rememberAccountHomeStates(id, known)
        accountAdded = {
            states.forgetKept()
            adding = false
        }
        when {
            adding -> Text("Add account")
            !known -> Text("Loading")
            id != null -> AccountHome(states, id) { Home(id) }
            else -> Text("Welcome")
        }
    }

    /** A home whose Settings page is saved state, like `MailboxScreen`'s. */
    @Composable
    private fun Home(id: Long) {
        var settings by rememberSaveable { mutableStateOf(false) }
        if (settings) {
            Text("Settings of $id")
        } else {
            TextButton(onClick = { settings = true }) { Text("Mailbox of $id") }
        }
    }

    private fun openSettings(id: Long) {
        compose.onNodeWithText("Mailbox of $id").performClick()
        compose.onNodeWithText("Settings of $id").assertIsDisplayed()
    }

    @Test
    fun backFromAddAccountLandsInSettings() {
        show()
        openSettings(1)
        adding = true
        compose.onNodeWithText("Add account").assertIsDisplayed()
        adding = false
        compose.onNodeWithText("Settings of 1").assertIsDisplayed()
    }

    @Test
    fun anotherAccountStartsFresh() {
        show()
        openSettings(1)
        account = 2L
        compose.onNodeWithText("Mailbox of 2").assertIsDisplayed()
        // Back to the first: its screens start fresh too, as before (a switch isn't a detour).
        account = 1L
        compose.onNodeWithText("Mailbox of 1").assertIsDisplayed()
    }

    @Test
    fun anAccountAddedFromSettingsStartsFresh() {
        show()
        openSettings(1)
        adding = true
        compose.onNodeWithText("Add account").assertIsDisplayed()
        // Add account closes first; the new account is shown only once it's read, a frame or more later.
        compose.runOnIdle { accountAdded() }
        compose.onNodeWithText("Mailbox of 1").assertIsDisplayed()
        account = 2L
        compose.onNodeWithText("Mailbox of 2").assertIsDisplayed()
        account = 1L
        compose.onNodeWithText("Mailbox of 1").assertIsDisplayed()
    }

    @Test
    fun noAccountLeftDropsTheLastOnesScreens() {
        show()
        openSettings(1)
        account = null
        compose.onNodeWithText("Welcome").assertIsDisplayed()
        // A new account given the same id doesn't open on the removed one's Settings.
        account = 1L
        compose.onNodeWithText("Mailbox of 1").assertIsDisplayed()
    }

    @Test
    fun recreatedOnAnotherAccountDropsTheRestoredOne() {
        val restoration = StateRestorationTester(compose)
        restoration.setContent { Host() }
        openSettings(1)
        adding = true
        compose.onNodeWithText("Add account").assertIsDisplayed()
        // The process is recreated with Add account open, on another account (the start view's choice), once
        // the accounts are read.
        recreatedLoading = true
        recreatedOn = 2L
        restoration.emulateSavedInstanceStateRestore()
        compose.onNodeWithText("Add account").assertIsDisplayed()
        recreatedLoading = false
        adding = false
        compose.onNodeWithText("Mailbox of 2").assertIsDisplayed()
        account = 2L
        compose.waitForIdle()
        recreatedOn = null
        // The first account, switched to later, doesn't open on the Settings page saved before.
        account = 1L
        compose.onNodeWithText("Mailbox of 1").assertIsDisplayed()
    }

    @Test
    fun recreatedOnTheSameAccountKeepsAddAccountsWayBack() {
        val restoration = StateRestorationTester(compose)
        restoration.setContent { Host() }
        openSettings(1)
        adding = true
        compose.onNodeWithText("Add account").assertIsDisplayed()
        // Recreated with Add account open: the first frames have no account until the accounts are read.
        recreatedLoading = true
        restoration.emulateSavedInstanceStateRestore()
        compose.onNodeWithText("Add account").assertIsDisplayed()
        recreatedLoading = false
        adding = false
        compose.onNodeWithText("Settings of 1").assertIsDisplayed()
    }

    @Test
    fun recreatedOnTheSameAccountKeepsItsOpenSettings() {
        val restoration = StateRestorationTester(compose)
        restoration.setContent { Host() }
        openSettings(1)
        recreatedLoading = true
        restoration.emulateSavedInstanceStateRestore()
        compose.onNodeWithText("Loading").assertIsDisplayed()
        // The accounts are read: the same account, on the page it was on.
        recreatedLoading = false
        redraws++
        compose.onNodeWithText("Settings of 1").assertIsDisplayed()
    }

    @Test
    fun anAccountAddedInARecreatedAppDropsTheRestoredHome() {
        val restoration = StateRestorationTester(compose)
        restoration.setContent { Host() }
        openSettings(1)
        adding = true
        compose.onNodeWithText("Add account").assertIsDisplayed()
        recreatedLoading = true
        restoration.emulateSavedInstanceStateRestore()
        // Added before the recreated app has read its accounts: no account is shown yet.
        compose.runOnIdle { accountAdded() }
        compose.onNodeWithText("Loading").assertIsDisplayed()
        // The read lands on the first account (a lost race, or the new one not found): its mailbox, fresh.
        recreatedLoading = false
        redraws++
        compose.onNodeWithText("Mailbox of 1").assertIsDisplayed()
    }
}
