package app.mailcrane.ui.account

import android.app.Application
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import app.mailcrane.R
import app.mailcrane.core.AccountDetails
import app.mailcrane.core.AccountDetailsCore
import app.mailcrane.core.AccountProtocol
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.AddAccountException
import app.mailcrane.core.ConnectionSecurity
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.LiveUpdatesEngine
import app.mailcrane.core.MailServer
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.MailcraneCore
import app.mailcrane.core.MessageAction
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.ServerConfig
import app.mailcrane.core.ServerSearchResult
import app.mailcrane.core.SignInKind
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.oauth.OAuthResult
import app.mailcrane.oauth.OAuthSignIn
import app.mailcrane.ui.ViewModelsUnderTest
import app.mailcrane.ui.messagelist.errorText
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** [FakeSetupCore] that records [signInAgain] calls, or refuses them with [refusal]. */
private class SignInAgainCore(
    var refusal: AddAccountException? = null,
) : MailcraneCore by FakeSetupCore({ 0L }) {
    val calls = mutableListOf<Pair<String, Long>>()

    override suspend fun signInAgain(
        signInId: String,
        accountId: Long,
    ) {
        calls += signInId to accountId
        refusal?.let { throw it }
    }

    val passwords = mutableListOf<Pair<Long, String>>()

    override suspend fun updatePassword(
        accountId: Long,
        password: String,
    ) {
        passwords += accountId to password
        refusal?.let { throw it }
    }
}

/** Records live-update restarts. */
private class FakeLive : LiveUpdatesEngine {
    val calls = mutableListOf<String>()

    override fun accountIds() = emptyList<Long>()

    override fun start(accountId: Long): Boolean {
        calls += "start $accountId"
        return true
    }

    override fun stop(accountId: Long) {
        calls += "stop $accountId"
    }
}

/** Gives inbox 10 for any account and records syncs. */
private class FakeInbox : MailboxCore {
    override val events = MutableSharedFlow<CoreEvent>()
    val synced = mutableListOf<Long>()

    override suspend fun listMessages(
        folderId: Long,
        offset: Int,
        limit: Int,
    ) = emptyList<MessageSummary>()

    override suspend fun syncFolder(folderId: Long) {
        synced += folderId
    }

    override suspend fun loadOlder(
        folderId: Long,
        count: Int,
    ) = 0

    override suspend fun refreshFolders(accountId: Long): Long? = 10

    override suspend fun listFolders(accountId: Long) = emptyList<FolderSummary>()

    override suspend fun swipeAction(
        messageId: Long,
        action: MessageAction,
        undoable: Boolean,
    ) = Unit

    override suspend fun undoAction(messageId: Long) = false

    override suspend fun searchMessages(
        accountId: Long,
        folderId: Long?,
        query: String,
        limit: Int,
        offset: Int,
    ) = emptyList<MessageSummary>()

    override suspend fun searchServer(
        folderId: Long,
        query: String,
    ) = ServerSearchResult(false, 0u, emptyList())
}

@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class SignInAgainTest {
    @org.junit.After
    fun resetOAuth() =
        app.mailcrane.oauth.OAuthSignIn
            .resetForTest()

    @get:Rule
    val compose = createComposeRule()

    @Before
    fun setUp() {
        Dispatchers.setMain(UnconfinedTestDispatcher())
    }

    /** Every view model a test made: `@After` clears them before `resetMain()`, so none outlives its test (#2026). */
    private val views = ViewModelsUnderTest()

    @After
    fun tearDown() {
        try {
            views.clear()
        } finally {
            Dispatchers.resetMain()
        }
    }

    private val live = FakeLive()
    private val inbox = FakeInbox()

    private fun viewModel(core: MailcraneCore) =
        views.make(SignInAgainViewModel::class) { SignInAgainViewModel(core, inbox, live) }.apply {
            io = UnconfinedTestDispatcher()
        }

    @Test
    fun aFinishedSignInIsKeptForTheSameAccountAndTheAccountsAreReadAgain() =
        runTest {
            // #663: Re-auth updates the stored token for the same account id.
            val core = SignInAgainCore()
            val vm = viewModel(core)
            assertEquals("google", vm.start(7)?.id)
            assertEquals(SignInAgainStep.WAITING, vm.step.value)
            val mine = vm.ownerFor(7)
            vm.onResult(OAuthResult.Returned, mine)
            // Back from the browser: checking, so the button is gone (#1153 review).
            assertEquals(SignInAgainStep.CHECKING, vm.step.value)
            vm.onResult(OAuthResult.SignedIn("signin-1"), mine)
            assertEquals(listOf("signin-1" to 7L), core.calls)
            assertEquals(SignInAgainStep.IDLE, vm.step.value)
            // #1150: held as an event, for each screen to act on once.
            assertEquals(7L, vm.signedIn.value?.accountId)
            // #740 review: live updates had stopped; they start again, and the inbox syncs.
            assertEquals(listOf("stop 7", "start 7"), live.calls)
            assertEquals(listOf(10L), inbox.synced)
        }

    @Test
    fun aResultThatArrivedWhileTheScreenWasRecreatedIsTakenOnce() {
        // 7 (#1150): the browser's result came back while no screen was collecting; the recreated banner takes it
        // from pending, finishes the sign-in, and a second screen showing it doesn't act again.
        OAuthSignIn.clock = { 0L }
        val core = SignInAgainCore()
        val vm = viewModel(core)
        vm.start(7)
        val attempt = OAuthSignIn.begin(vm.ownerFor(7))
        vm.started(attempt)
        OAuthSignIn.report(OAuthResult.SignedIn("signin-r"), attempt)
        var shown = 0
        compose.setContent {
            SignInAgainBanner(AccountSummary(7, "a.user@example.com", "A"), onSignedIn = { shown++ }, viewModel = vm)
        }
        compose.waitForIdle()
        assertEquals(listOf("signin-r" to 7L), core.calls)
        assertEquals("onSignedIn once", 1, shown)
        assertNull(OAuthSignIn.pending.value)
        vm.onPending(OAuthSignIn.pending.value)
        assertEquals(listOf("signin-r" to 7L), core.calls)
    }

    @Test
    fun aSecondTapAfterTheBrowserReturnedDoesNotDropTheApprovedSignIn() {
        // #1153 review: once back from the browser the banner is checking, so a second tap can't start a new sign-in
        // (which would bump the attempt and drop the first, approved result); the first still finishes.
        OAuthSignIn.clock = { 0L }
        val core = SignInAgainCore()
        val vm = viewModel(core)
        vm.start(7)
        val attempt = OAuthSignIn.begin(vm.ownerFor(7))
        vm.started(attempt)
        OAuthSignIn.report(OAuthResult.Returned, attempt)
        vm.onPending(OAuthSignIn.pending.value)
        assertEquals(SignInAgainStep.CHECKING, vm.step.value)
        assertNull("the second tap is refused", vm.start(7))
        OAuthSignIn.report(OAuthResult.SignedIn("signin-1"), attempt)
        vm.onPending(OAuthSignIn.pending.value)
        assertEquals(listOf("signin-1" to 7L), core.calls)
        assertEquals(SignInAgainStep.IDLE, vm.step.value)
    }

    @Test
    fun eachScreenActsOnceOnASignInFinishedAfterItAppeared() {
        // #1150 self-review: the banner and the Update password dialog share a view model; both act on a new
        // sign-in, once each, and neither replays one that finished before it appeared.
        val vm = viewModel(SignInAgainCore())
        vm.updatePassword(7, "old")
        var banner = 0
        var dialog = 0
        compose.setContent {
            OnSignedIn(vm, 7) { banner++ }
            OnSignedIn(vm, 7) { dialog++ }
        }
        compose.waitForIdle()
        assertEquals("an earlier sign-in isn't replayed", 0 to 0, banner to dialog)
        vm.updatePassword(7, "new")
        compose.waitForIdle()
        assertEquals(1 to 1, banner to dialog)
        compose.waitForIdle()
        assertEquals("once each", 1 to 1, banner to dialog)
    }

    @Test
    fun aSignInIsActedOnOnceAcrossARecreation() {
        // #1150: the last event seen is saved, so a recreated dialog acts on a newer sign-in but never again on
        // the one it already closed for.
        val vm = viewModel(SignInAgainCore())
        var acted = 0
        val restore = StateRestorationTester(compose)
        restore.setContent { OnSignedIn(vm, 7) { acted++ } }
        compose.waitForIdle()
        vm.updatePassword(7, "new")
        restore.emulateSavedInstanceStateRestore()
        compose.waitForIdle()
        assertEquals("not replayed after the restore", 1, acted)
        vm.updatePassword(7, "newer")
        compose.waitForIdle()
        assertEquals(2, acted)
    }

    @Test
    fun aSignInIsActedOnAfterTheProcessWasRestored() {
        // #1153 self-review: after a process death the saved "last seen" outlives the view model, whose count starts
        // again; the new view model's first sign-in still closes the dialog.
        val before = viewModel(SignInAgainCore())
        var vm by mutableStateOf(before)
        var acted = 0
        val restore = StateRestorationTester(compose)
        restore.setContent { OnSignedIn(vm, 7) { acted++ } }
        before.updatePassword(7, "one")
        compose.waitForIdle()
        assertEquals(1, acted)
        vm = viewModel(SignInAgainCore())
        restore.emulateSavedInstanceStateRestore()
        compose.waitForIdle()
        vm.updatePassword(7, "two")
        compose.waitForIdle()
        assertEquals(2, acted)
    }

    @Test
    fun anotherAccountsSignInIsNotActedOn() {
        val vm = viewModel(SignInAgainCore())
        var acted = 0
        compose.setContent { OnSignedIn(vm, 7) { acted++ } }
        vm.updatePassword(8, "other")
        compose.waitForIdle()
        assertEquals(0, acted)
    }

    @Test
    fun aSignInNobodyAskedForIsIgnored() {
        // Another screen's sign-in (adding an account) must not be attached to this account.
        val core = SignInAgainCore()
        val vm = viewModel(core)
        vm.onResult(OAuthResult.SignedIn("signin-other"), null)
        assertTrue(core.calls.isEmpty())
        assertEquals(SignInAgainStep.IDLE, vm.step.value)
        // #740 review: with two banners waiting (All inboxes), account 8's sign-in isn't fed to account 7's.
        vm.start(7)
        vm.onResult(OAuthResult.SignedIn("signin-for-8"), vm.ownerFor(8))
        assertTrue(core.calls.isEmpty())
        assertEquals(SignInAgainStep.WAITING, vm.step.value)
    }

    @Test
    fun anotherAccountOrABrowserFailureSaysSoAndCanBeTriedAgain() {
        val core = SignInAgainCore(refusal = AddAccountException.AuthFailed(MailServer.IMAP))
        val vm = viewModel(core)
        val mine = vm.ownerFor(7)
        vm.start(7)
        vm.onResult(OAuthResult.SignedIn("signin-wrong-account"), mine)
        assertEquals(SignInAgainStep.FAILED, vm.step.value)
        // Once failed, a late result for the closed sign-in does nothing.
        vm.onResult(OAuthResult.SignedIn("signin-late"), mine)
        assertEquals(1, core.calls.size)
        assertTrue("no restart after a failure", live.calls.isEmpty())

        // #740 review: the servers couldn't be reached is not "choose the same account".
        core.refusal = AddAccountException.CannotConnect(MailServer.IMAP)
        vm.start(7)
        vm.onResult(OAuthResult.SignedIn("signin-offline"), mine)
        assertEquals(SignInAgainStep.UNREACHABLE, vm.step.value)

        vm.start(7)
        vm.onResult(OAuthResult.Failed(null), mine)
        assertEquals(SignInAgainStep.FAILED, vm.step.value)
        vm.start(7)
        vm.notStarted()
        assertEquals(SignInAgainStep.FAILED, vm.step.value)
    }

    @Test
    fun theBannerNamesTheAccountAndOffersSignInWhereTheBuildCan() {
        var taps = 0
        compose.setContent {
            MailcraneTheme {
                SignInAgainContent("ann@example.org", SignInAgainStep.FAILED, canSignIn = true) { taps++ }
            }
        }
        compose.onNodeWithText("ann@example.org", substring = true).assertExists()
        compose.onNodeWithText("Couldn’t sign in again", substring = true).assertExists()
        compose.onNodeWithText("Sign in again").performClick()
        assertEquals(1, taps)
    }

    @Test
    fun withoutSignInWithGoogleTheBannerOnlyExplains() {
        // Debug builds have no Sign in with Google (#405).
        compose.setContent {
            MailcraneTheme { SignInAgainContent("ann@example.org", SignInAgainStep.IDLE, canSignIn = false) {} }
        }
        compose.onAllNodesWithText("Sign in again").assertCountEquals(0)
    }

    @Test
    fun aCheckedNewPasswordSignsThePasswordAccountInAgain() =
        runTest {
            // #766 part 3: Update password; the core checks it, then live updates restart and the inbox syncs.
            val core = SignInAgainCore()
            val vm = viewModel(core)
            vm.updatePassword(7, "new-s3cret")
            assertEquals(listOf(7L to "new-s3cret"), core.passwords)
            // 8 (#1150): held as an event, so a screen recreated after Save still sees it.
            assertEquals(7L, vm.signedIn.value?.accountId)
            assertEquals(null, vm.passwordError.value)
            assertEquals(listOf("stop 7", "start 7"), live.calls)
            assertEquals(listOf(10L), inbox.synced)
        }

    @Test
    fun aRefusedNewPasswordSaysWhyAsSetupDoesAndKeepsTheOldOne() {
        val core = SignInAgainCore(refusal = AddAccountException.AuthFailed(MailServer.IMAP))
        val vm = viewModel(core)
        vm.updatePassword(7, "wrong")
        assertEquals(SetupError(SetupFailure.AUTH_FAILED, MailServer.IMAP), vm.passwordError.value)
        assertEquals(SignInAgainStep.IDLE, vm.step.value)
        assertTrue("no restart after a refusal", live.calls.isEmpty())
        vm.dismissPasswordError()
        assertEquals(null, vm.passwordError.value)
    }

    @Test
    fun aPasswordAccountsBannerSaysThePasswordStoppedWorkingAndOffersUpdatePassword() {
        var taps = 0
        compose.setContent {
            MailcraneTheme {
                SignInAgainContent(
                    "ann@example.org",
                    SignInAgainStep.IDLE,
                    canSignIn = true,
                    password = true,
                ) { taps++ }
            }
        }
        compose.onNodeWithText("stopped accepting the password for ann@example.org", substring = true).assertExists()
        compose.onNodeWithText("Update password").performClick()
        assertEquals(1, taps)
    }

    @Test
    fun aSendingOnlySignOutSaysMailStillArrives() {
        compose.setContent {
            MailcraneTheme {
                SignInAgainContent("ann@example.org", SignInAgainStep.IDLE, canSignIn = true, sendingOnly = true) {}
            }
        }
        compose.onNodeWithText("can’t send from ann@example.org", substring = true).assertExists()
        compose.onNodeWithText("New mail still arrives", substring = true).assertExists()
    }

    @Test
    fun updatePasswordShowsTheAccountsServerAndSavesWhatWasTyped() {
        val saved = mutableListOf<String>()
        compose.setContent {
            MailcraneTheme {
                UpdatePasswordContent(
                    username = "ann@example.org",
                    server = "imap.example.org",
                    checking = false,
                    error = "The server didn’t accept it.",
                    onSave = { saved += it },
                    onDismiss = {},
                )
            }
        }
        compose.onNodeWithText("For \u2066ann@example.org\u2069 on \u2066imap.example.org\u2069").assertExists()
        compose.onNodeWithText("The server didn’t accept it.").assertExists()
        compose.onNodeWithText("Save").assertIsNotEnabled()
        compose.onNodeWithTag("update-password-field").performTextInput("new-s3cret")
        compose.onNodeWithText("Save").performClick()
        assertEquals(listOf("new-s3cret"), saved)
    }

    @Test
    fun aBannersStateStaysWithItsAccountWhenTheListIsReordered() {
        // #895 review: with B's Update password open and its password typed, re-reading the accounts in another
        // order must not hand that dialog (and the password) to A.
        val a = AccountSummary(1, "a.user@example.com", "A")
        val b = AccountSummary(2, "b.user@example.com", "B")
        var accounts by mutableStateOf(listOf(a, b))
        compose.setContent {
            MailcraneTheme {
                SignInAgainBanners(accounts, onSignedIn = {}) { account ->
                    var typed by remember { mutableStateOf("") }
                    Column {
                        Text("banner ${account.email}: ${typed.ifEmpty { "nothing" }}")
                        if (account == b) Button(onClick = { typed = "b-secret" }) { Text("type for b") }
                    }
                }
            }
        }
        compose.onNodeWithText("type for b").performClick()
        compose.onNodeWithText("banner b.user@example.com: b-secret").assertExists()
        accounts = listOf(b, a)
        compose.onNodeWithText("banner b.user@example.com: b-secret").assertExists()
        compose.onNodeWithText("banner a.user@example.com: nothing").assertExists()
    }

    @Test
    fun aPasswordWithALineBreakSaysSoAndCantBeSaved() {
        compose.setContent {
            MailcraneTheme {
                UpdatePasswordContent(
                    "ann@example.org",
                    null,
                    checking = false,
                    error = null,
                    onSave = {},
                    onDismiss = {},
                )
            }
        }
        compose.onNodeWithTag("update-password-field").performTextInput("pass\nword")
        compose.onNodeWithText("A password can’t contain a line break.").assertExists()
        compose.onNodeWithText("Save").assertIsNotEnabled()
    }

    @Test
    fun theDialogsDetailsComeFromTheAccount() =
        runTest {
            val details =
                object : AccountDetailsCore {
                    override suspend fun accountDetails(accountId: Long): AccountDetails? =
                        when (accountId) {
                            7L ->
                                AccountDetails(
                                    protocol = AccountProtocol.IMAP,
                                    signIn = SignInKind.PASSWORD,
                                    username = "ann",
                                    incoming = ServerConfig("imap.example.org", 993u, ConnectionSecurity.TLS),
                                    outgoing = null,
                                    localOnly = false,
                                )
                            9L ->
                                AccountDetails(
                                    protocol = AccountProtocol.JMAP,
                                    signIn = SignInKind.PASSWORD,
                                    username = "ann",
                                    incoming = ServerConfig("api.example.org", 443u, ConnectionSecurity.TLS),
                                    outgoing = null,
                                    localOnly = false,
                                )
                            else -> null
                        }

                    override suspend fun unsentCount(accountId: Long): Int = 0
                }
            val vm =
                views.make(SignInAgainViewModel::class) {
                    SignInAgainViewModel(SignInAgainCore(), inbox, live, details)
                }
            assertEquals(AccountDetailsLoader("ann", "imap.example.org"), vm.detailsFor(7))
            assertEquals(AccountDetailsLoader(), vm.detailsFor(8))
            assertEquals(AccountDetailsLoader("ann", "api.example.org", jmap = true), vm.detailsFor(9))
        }

    /** #1194: a JMAP account's Update password takes an API token too, and says where to make one. */
    @Test
    fun aJmapAccountsDialogAsksForAPasswordOrToken() {
        compose.setContent {
            MailcraneTheme {
                UpdatePasswordContent(
                    username = "ann@example.org",
                    server = "api.example.org",
                    checking = false,
                    error = null,
                    onSave = {},
                    onDismiss = {},
                    jmap = true,
                )
            }
        }
        compose.onNodeWithText("Password or API token").assertExists()
        compose.onNodeWithText("make an API token", substring = true).assertExists()
    }

    @Test
    fun aSyncThatFindsTheSignInExpiredSaysSo() {
        assertEquals(R.string.sync_error_sign_in_again, errorText(SyncErrorKind.SIGN_IN_AGAIN))
    }
}
