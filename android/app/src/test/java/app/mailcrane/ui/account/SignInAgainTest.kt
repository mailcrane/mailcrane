package app.mailcrane.ui.account

import android.app.Application
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.R
import app.mailcrane.core.AddAccountException
import app.mailcrane.core.MailServer
import app.mailcrane.core.MailcraneCore
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.oauth.OAuthResult
import app.mailcrane.ui.messagelist.errorText
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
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
}

@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class SignInAgainTest {
    @get:Rule
    val compose = createComposeRule()

    @Before
    fun setUp() {
        Dispatchers.setMain(UnconfinedTestDispatcher())
    }

    @After
    fun tearDown() {
        Dispatchers.resetMain()
    }

    @Test
    fun aFinishedSignInIsKeptForTheSameAccountAndTheAccountsAreReadAgain() =
        runTest {
            // #663: Re-auth updates the stored token for the same account id.
            val core = SignInAgainCore()
            val vm = SignInAgainViewModel(core)
            val signedIn = mutableListOf<Long>()
            backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) { vm.signedIn.collect { signedIn += it } }
            assertEquals("google", vm.start(7)?.id)
            assertEquals(SignInAgainStep.WAITING, vm.step.value)
            vm.onResult(OAuthResult.Returned)
            assertEquals(SignInAgainStep.WAITING, vm.step.value)
            vm.onResult(OAuthResult.SignedIn("signin-1"))
            assertEquals(listOf("signin-1" to 7L), core.calls)
            assertEquals(SignInAgainStep.IDLE, vm.step.value)
            assertEquals(listOf(7L), signedIn)
        }

    @Test
    fun aSignInNobodyAskedForIsIgnored() {
        // Another screen's sign-in (adding an account) must not be attached to this account.
        val core = SignInAgainCore()
        val vm = SignInAgainViewModel(core)
        vm.onResult(OAuthResult.SignedIn("signin-other"))
        assertTrue(core.calls.isEmpty())
        assertEquals(SignInAgainStep.IDLE, vm.step.value)
    }

    @Test
    fun anotherAccountOrABrowserFailureSaysSoAndCanBeTriedAgain() {
        val core = SignInAgainCore(refusal = AddAccountException.AuthFailed(MailServer.IMAP))
        val vm = SignInAgainViewModel(core)
        vm.start(7)
        vm.onResult(OAuthResult.SignedIn("signin-wrong-account"))
        assertEquals(SignInAgainStep.FAILED, vm.step.value)
        // Once failed, a late result for the closed sign-in does nothing.
        vm.onResult(OAuthResult.SignedIn("signin-late"))
        assertEquals(1, core.calls.size)

        vm.start(7)
        vm.onResult(OAuthResult.Failed(null))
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
    fun aSyncThatFindsTheSignInExpiredSaysSo() {
        assertEquals(R.string.sync_error_sign_in_again, errorText(SyncErrorKind.SIGN_IN_AGAIN))
    }
}
