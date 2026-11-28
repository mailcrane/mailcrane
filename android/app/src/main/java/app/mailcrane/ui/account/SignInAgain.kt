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
import app.mailcrane.core.MailcraneCore
import app.mailcrane.core.OAuthFailure
import app.mailcrane.core.OAuthProviderConfig
import app.mailcrane.oauth.OAuthResult
import app.mailcrane.oauth.OAuthSignIn
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import javax.inject.Inject

/** Where signing an account in again stands (#663). */
enum class SignInAgainStep {
    IDLE,

    /** The provider's page is open in the browser; nothing has come back yet. */
    WAITING,

    /** The browser sign-in or the check of the new token failed; the user can try again. */
    FAILED,
}

/**
 * Signs an account in again after its provider stopped accepting it (#663): opens the provider's page, and
 * when the browser comes back, has the core check the new sign-in against this account and keep it.
 */
@HiltViewModel
class SignInAgainViewModel
    @Inject
    constructor(
        private val core: MailcraneCore,
    ) : ViewModel() {
        private val _step = MutableStateFlow(SignInAgainStep.IDLE)
        val step: StateFlow<SignInAgainStep> = _step.asStateFlow()

        private val _signedIn = MutableSharedFlow<Long>(extraBufferCapacity = 1)

        /** An account id, once it is signed in again: re-read the accounts. */
        val signedIn: SharedFlow<Long> = _signedIn.asSharedFlow()

        /** The account the open sign-in is for; null when none is open, so other sign-ins are ignored. */
        private var forAccount: Long? = null

        /** The provider page to open for [accountId], or null (and [SignInAgainStep.FAILED]) if there is none. */
        fun start(accountId: Long): OAuthProviderConfig? {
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

        /** How the browser sign-in ended ([OAuthSignIn.results]). */
        fun onResult(result: OAuthResult) {
            val account = forAccount ?: return
            when (result) {
                OAuthResult.Returned -> {}
                is OAuthResult.Failed -> {
                    forAccount = null
                    _step.value = SignInAgainStep.FAILED
                }
                is OAuthResult.SignedIn ->
                    viewModelScope.launch {
                        try {
                            core.signInAgain(result.signInId, account)
                            forAccount = null
                            _step.value = SignInAgainStep.IDLE
                            _signedIn.tryEmit(account)
                        } catch (e: CancellationException) {
                            throw e
                        } catch (e: AddAccountException) {
                            // Another account chosen in the browser, or its servers couldn't be reached.
                            forAccount = null
                            _step.value = SignInAgainStep.FAILED
                        }
                    }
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
                if (!OAuthSignIn.start(context, provider, account.email)) viewModel.notStarted()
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
                    SignInAgainStep.FAILED -> R.string.sign_in_again_failed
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
            if (canSignIn) {
                // Still offered while waiting: a browser closed without finishing would otherwise leave no way on.
                TextButton(onClick = onSignIn) { Text(stringResource(R.string.sign_in_again_action)) }
            }
        }
    }
}
