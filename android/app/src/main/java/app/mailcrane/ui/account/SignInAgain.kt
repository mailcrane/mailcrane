package app.mailcrane.ui.account

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.AddAccountException
import app.mailcrane.core.LiveUpdatesEngine
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.MailcraneCore
import app.mailcrane.core.OAuthFailure
import app.mailcrane.core.OAuthProviderConfig
import app.mailcrane.core.SyncFailure
import app.mailcrane.oauth.OAuthResult
import app.mailcrane.oauth.OAuthSignIn
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import javax.inject.Inject

/** Where signing an account in again stands (#663). */
enum class SignInAgainStep {
    IDLE,

    /** The provider's page is open in the browser; nothing has come back yet. */
    WAITING,

    /** The new sign-in is being checked against the account's servers. */
    CHECKING,

    /** The sign-in was refused or wasn't for this account; the user can try again. */
    FAILED,

    /** The account's servers couldn't be reached to check it; the user can try again (#740 review). */
    UNREACHABLE,
}

/**
 * Signs an account in again after its provider stopped accepting it (#663): opens the provider's page, and
 * when the browser comes back, has the core check the new sign-in against this account and keep it, then
 * restarts the account's live updates and syncs its inbox.
 */
@HiltViewModel
class SignInAgainViewModel
    @Inject
    constructor(
        private val core: MailcraneCore,
        private val mailbox: MailboxCore,
        private val live: LiveUpdatesEngine,
    ) : ViewModel() {
        private val _step = MutableStateFlow(SignInAgainStep.IDLE)
        val step: StateFlow<SignInAgainStep> = _step.asStateFlow()

        private val _signedIn = MutableSharedFlow<Long>(extraBufferCapacity = 1)

        /** An account id, once it is signed in again: re-read the accounts. */
        val signedIn: SharedFlow<Long> = _signedIn.asSharedFlow()

        /** For the blocking live-update calls; tests swap it. */
        internal var io: CoroutineDispatcher = Dispatchers.IO

        /** The account the open sign-in is for; null when none is open. */
        private var forAccount: Long? = null

        /** The [OAuthSignIn.owner] this view model's sign-ins carry, so it ignores other screens' (#740 review). */
        fun ownerFor(accountId: Long) = "sign-in-again-$accountId"

        /**
         * The provider page to open for [accountId], or null if there is none ([SignInAgainStep.FAILED]) or a
         * sign-in is being checked right now (a second tap then waits for it).
         */
        fun start(accountId: Long): OAuthProviderConfig? {
            if (_step.value == SignInAgainStep.CHECKING) return null
            val provider =
                try {
                    core.googleOAuthProvider()
                } catch (e: OAuthFailure) {
                    _step.value = SignInAgainStep.FAILED
                    return null
                }
            forAccount = accountId
            _step.value = SignInAgainStep.WAITING
            return provider
        }

        /** No browser could be opened. */
        fun notStarted() {
            forAccount = null
            _step.value = SignInAgainStep.FAILED
        }

        /** How a browser sign-in ended ([OAuthSignIn.results]); [owner] is who started it. */
        fun onResult(
            result: OAuthResult,
            owner: String? = OAuthSignIn.owner,
        ) {
            val account = forAccount ?: return
            // Another screen's sign-in, or another account's banner (#740 review).
            if (owner != ownerFor(account)) return
            when (result) {
                OAuthResult.Returned -> {}
                is OAuthResult.Failed -> {
                    forAccount = null
                    _step.value = SignInAgainStep.FAILED
                }
                is OAuthResult.SignedIn -> {
                    forAccount = null
                    _step.value = SignInAgainStep.CHECKING
                    viewModelScope.launch { check(result.signInId, account) }
                }
            }
        }

        private suspend fun check(
            signInId: String,
            account: Long,
        ) {
            try {
                core.signInAgain(signInId, account)
            } catch (e: CancellationException) {
                throw e
            } catch (e: AddAccountException) {
                _step.value =
                    when (e) {
                        // Another Google account chosen, or no lasting sign-in came back.
                        is AddAccountException.AuthFailed, is AddAccountException.SaveFailed -> SignInAgainStep.FAILED
                        else -> SignInAgainStep.UNREACHABLE
                    }
                return
            }
            _step.value = SignInAgainStep.IDLE
            _signedIn.tryEmit(account)
            resume(account)
        }

        /**
         * Live updates stopped when the sign-in was refused, and the browser's return may have restarted them
         * before the new token was kept (#740 review): start them again, and fetch what arrived meanwhile.
         */
        private suspend fun resume(account: Long) {
            withContext(io) {
                live.stop(account)
                live.start(account)
            }
            try {
                mailbox.refreshFolders(account)?.let { mailbox.syncFolder(it) }
            } catch (e: SyncFailure) {
                // The next sync tries again; the account is signed in.
            }
        }
    }

/**
 * "Sign in again" for [account] (#663), above its messages: its sign-in expired or was revoked, so mail isn't
 * syncing. [onSignedIn] once it is signed in again, so the accounts are read again and the banner goes.
 */
@Composable
fun SignInAgainBanner(
    account: AccountSummary,
    onSignedIn: () -> Unit,
    viewModel: SignInAgainViewModel = hiltViewModel(key = "sign-in-again-${account.id}"),
) {
    val step by viewModel.step.collectAsStateWithLifecycle()
    val context = LocalContext.current
    val signedIn by rememberUpdatedState(onSignedIn)
    LaunchedEffect(viewModel) { OAuthSignIn.results.collect(viewModel::onResult) }
    LaunchedEffect(viewModel) { viewModel.signedIn.collect { signedIn() } }
    SignInAgainContent(
        email = account.email,
        step = step,
        // Sign in with Google is in release builds only (#405).
        canSignIn = OAuthSignIn.AVAILABLE,
        onSignIn = {
            viewModel.start(account.id)?.let { provider ->
                if (!OAuthSignIn.start(context, provider, account.email, viewModel.ownerFor(account.id))) {
                    viewModel.notStarted()
                }
            }
        },
    )
}

@Composable
internal fun SignInAgainContent(
    email: String,
    step: SignInAgainStep,
    canSignIn: Boolean,
    onSignIn: () -> Unit,
) {
    Surface(color = MaterialTheme.colorScheme.errorContainer, modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.padding(start = 16.dp, end = 8.dp, top = 12.dp, bottom = 4.dp)) {
            Text(
                stringResource(R.string.sign_in_again_banner, email),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onErrorContainer,
                modifier = Modifier.padding(end = 8.dp),
            )
            val status =
                when (step) {
                    SignInAgainStep.WAITING -> R.string.sign_in_again_waiting
                    SignInAgainStep.CHECKING -> R.string.sign_in_again_checking
                    SignInAgainStep.FAILED -> R.string.sign_in_again_failed
                    SignInAgainStep.UNREACHABLE -> R.string.sign_in_again_unreachable
                    SignInAgainStep.IDLE -> null
                }
            if (status != null) {
                Text(
                    stringResource(status),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onErrorContainer,
                    modifier =
                        Modifier
                            .padding(top = 4.dp, end = 8.dp)
                            .semantics { liveRegion = LiveRegionMode.Polite },
                )
            }
            if (canSignIn && step != SignInAgainStep.CHECKING) {
                // Still offered while waiting: a browser closed without finishing would otherwise leave no way on.
                TextButton(onClick = onSignIn) { Text(stringResource(R.string.sign_in_again_action)) }
            }
        }
    }
}
