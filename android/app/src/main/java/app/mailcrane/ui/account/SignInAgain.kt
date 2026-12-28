package app.mailcrane.ui.account

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.AccountDetails
import app.mailcrane.core.AccountDetailsCore
import app.mailcrane.core.AccountProtocol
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
import app.mailcrane.oauth.PendingOAuth
import app.mailcrane.security.SecureWindowWhileShown
import app.mailcrane.ui.text.ltrIsolate
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.util.UUID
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
 * Runs [action] once for each sign-in [viewModel] finishes after this first appears (#1150). The last one acted on
 * survives a recreation, so one that finished meanwhile still runs it; one that finished before this appeared
 * doesn't. Each caller keeps its own, so the banner and the Update password dialog sharing a view model both act.
 */
@Composable
fun OnSignedIn(
    viewModel: SignInAgainViewModel,
    accountId: Long,
    action: () -> Unit,
) {
    val current by rememberUpdatedState(action)
    // The last event acted on, as "<view model instance>:<seq>". The instance tells a view model made after a process
    // death (whose count starts again) from the one the saved value came from (#1153 self-review).
    var seen by rememberSaveable(accountId) {
        mutableStateOf(
            viewModel.signedIn.value
                ?.key
                .orEmpty(),
        )
    }
    val done by viewModel.signedIn.collectAsStateWithLifecycle()
    LaunchedEffect(done) {
        val event = done ?: return@LaunchedEffect
        if (event.accountId != accountId || !event.isNewerThan(seen)) return@LaunchedEffect
        seen = event.key
        current()
    }
}

/** A sign-in finished for [accountId]; [seq] tells events apart, so each screen acts on one once (#1150). */
data class SignedInEvent(
    val accountId: Long,
    val seq: Long,
    val instance: String,
) {
    /** How a screen saves the last event it acted on. */
    val key: String get() = "$instance:$seq"

    /** Newer than the saved [seen] key: from another view model instance, or a later one from the same. */
    fun isNewerThan(seen: String): Boolean {
        val at = seen.lastIndexOf(':')
        if (at < 0 || seen.substring(0, at) != instance) return true
        return seq > (seen.substring(at + 1).toLongOrNull() ?: 0L)
    }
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
        private val accounts: AccountDetailsCore = NoAccountDetails,
    ) : ViewModel() {
        private val _step = MutableStateFlow(SignInAgainStep.IDLE)
        val step: StateFlow<SignInAgainStep> = _step.asStateFlow()

        private val _signedIn = MutableStateFlow<SignedInEvent?>(null)
        private var signedInSeq = 0L
        private val instance = UUID.randomUUID().toString()

        /**
         * The latest sign-in finished here ([SignedInEvent]): re-read the accounts. A `StateFlow` (#1150), so a
         * screen recreated while the check ran still sees it (a `SharedFlow` with no replay dropped it when none was
         * collecting). Each screen acts on an event once, by its [SignedInEvent.seq], so two screens sharing this
         * view model (the banner and the Update password dialog) both see it, and nothing has to clear it.
         */
        val signedIn: StateFlow<SignedInEvent?> = _signedIn.asStateFlow()

        private fun signedInNow(accountId: Long) {
            signedInSeq += 1
            _signedIn.value = SignedInEvent(accountId, signedInSeq, instance)
        }

        /** The attempt of the browser sign-in this view model opened ([OAuthSignIn.start]); null when none is open. */
        private var attempt: Long? = null

        /** The browser opened for [forAccount]'s sign-in: only its result is taken (#1150). */
        fun started(attempt: Long) {
            this.attempt = attempt
        }

        /**
         * A pending browser result ([OAuthSignIn.pending], #1150): taken and acted on only when it's the sign-in this
         * view model opened, for its account; left for its owner otherwise.
         */
        fun onPending(pending: PendingOAuth?) {
            val account = forAccount ?: return
            val mine = attempt ?: return
            if (pending == null || pending.attempt != mine || pending.owner != ownerFor(account)) return
            OAuthSignIn.take(mine, pending.owner)?.let { onResult(it, pending.owner) }
        }

        /** For the blocking live-update calls; tests swap it. */
        internal var io: CoroutineDispatcher = Dispatchers.IO

        /** The account the open sign-in is for; null when none is open. */
        private var forAccount: Long? = null

        private val _passwordError = MutableStateFlow<SetupError?>(null)

        /** Why the last Update password was refused, worded as setup words it (#766); null when none. */
        val passwordError: StateFlow<SetupError?> = _passwordError.asStateFlow()

        /**
         * Update password for a password account the server signed out (#766): the core checks [password]
         * against the account's own servers before keeping it. Then live updates restart and the inbox syncs,
         * as after an OAuth sign-in.
         */
        fun updatePassword(
            accountId: Long,
            password: String,
        ) {
            if (_step.value == SignInAgainStep.CHECKING) return
            _passwordError.value = null
            _step.value = SignInAgainStep.CHECKING
            viewModelScope.launch {
                try {
                    core.updatePassword(accountId, password)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: AddAccountException) {
                    _passwordError.value = e.toSetupError()
                    _step.value = SignInAgainStep.IDLE
                    return@launch
                }
                _step.value = SignInAgainStep.IDLE
                signedInNow(accountId)
                resume(accountId)
            }
        }

        /** The Update password dialog was opened or closed: an earlier refusal goes (#895 review). */
        fun dismissPasswordError() {
            _passwordError.value = null
        }

        /** The account's login name and incoming server, for Update password; empty if unreadable. */
        suspend fun detailsFor(accountId: Long): AccountDetailsLoader =
            try {
                accounts.accountDetails(accountId)?.let {
                    AccountDetailsLoader(it.username, it.incoming.host, jmap = it.protocol == AccountProtocol.JMAP)
                }
                    ?: AccountDetailsLoader()
            } catch (e: CancellationException) {
                throw e
            } catch (e: SyncFailure) {
                AccountDetailsLoader()
            }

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

        /** How a browser sign-in ended (taken from [OAuthSignIn.pending] by [onPending]); [owner] is who started it. */
        fun onResult(
            result: OAuthResult,
            owner: String? = OAuthSignIn.owner,
        ) {
            val account = forAccount ?: return
            // Another screen's sign-in, or another account's banner (#740 review).
            if (owner != ownerFor(account)) return
            when (result) {
                // Back from the browser, the code is being exchanged: checking from here, so the button is gone and a
                // second tap can't start a new sign-in that would drop this approved one (#1153 review).
                OAuthResult.Returned -> _step.value = SignInAgainStep.CHECKING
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
            signedInNow(account)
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
                mailbox.refreshFoldersInBackground(account)?.let { mailbox.syncFolderInBackground(it) }
            } catch (e: SyncFailure) {
                // The next sync tries again; the account is signed in.
            }
        }
    }

/**
 * "Sign in again" for [account] (#663, #766), above its messages: a server signed it out. An OAuth account
 * reopens its provider's sign-in; a password account opens Update password. When only sending is signed out,
 * the banner says so: mail still arrives. [onSignedIn] once it is signed in again, so the accounts are read
 * again and the banner goes.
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
    var updatingPassword by rememberSaveable(account.id) { mutableStateOf(false) }
    // A result that arrived while the screen was recreated is still there to take (#1150).
    LaunchedEffect(viewModel) { OAuthSignIn.pending.collect(viewModel::onPending) }
    OnSignedIn(viewModel, account.id) {
        updatingPassword = false
        signedIn()
    }
    SignInAgainContent(
        email = account.email,
        step = step,
        sendingOnly = account.sendingSignedOut && !account.receivingSignedOut,
        password = account.signsInWithPassword,
        // Sign in with Google is in release builds only (#405); Update password works everywhere.
        canSignIn = account.signsInWithPassword || OAuthSignIn.AVAILABLE,
        onSignIn = {
            if (account.signsInWithPassword) {
                viewModel.dismissPasswordError()
                updatingPassword = true
            } else {
                viewModel.start(account.id)?.let { provider ->
                    val attempt = OAuthSignIn.start(context, provider, account.email, viewModel.ownerFor(account.id))
                    if (attempt == null) viewModel.notStarted() else viewModel.started(attempt)
                }
            }
        },
    )
    if (updatingPassword) {
        UpdatePasswordDialog(
            account = account,
            viewModel = viewModel,
            onDismiss = {
                updatingPassword = false
                viewModel.dismissPasswordError()
            },
        )
    }
}

/**
 * One [SignInAgainBanner] per account, each keyed by its id (#895 review): an open Update password dialog and
 * what's typed in it stay with their account when the list is re-read and reordered.
 */
@Composable
fun SignInAgainBanners(
    accounts: List<AccountSummary>,
    onSignedIn: () -> Unit,
    banner: @Composable (AccountSummary) -> Unit = { SignInAgainBanner(it, onSignedIn = onSignedIn) },
) {
    Column {
        accounts.forEach { account -> key(account.id) { banner(account) } }
    }
}

/**
 * Update password (#766): a new password for [account], checked against its own servers before it's kept.
 * The server and username are the account's own, shown and not editable. A refusal says why, worded as setup
 * words it, and keeps the old password.
 */
@Composable
fun UpdatePasswordDialog(
    account: AccountSummary,
    viewModel: SignInAgainViewModel,
    onDismiss: () -> Unit,
) {
    val details = rememberAccountDetails(account.id, viewModel)
    val step by viewModel.step.collectAsStateWithLifecycle()
    val error by viewModel.passwordError.collectAsStateWithLifecycle()
    UpdatePasswordContent(
        username = details.username ?: account.email,
        server = details.server,
        jmap = details.jmap,
        checking = step == SignInAgainStep.CHECKING,
        error = error?.let { stringResource(it.message()) },
        onSave = { viewModel.updatePassword(account.id, it) },
        onDismiss = onDismiss,
    )
}

/**
 * The account's login name and incoming server, for Update password; null until read, or if unreadable. [jmap]: a JMAP
 * account, which takes an API token too (#1194).
 */
data class AccountDetailsLoader(
    val username: String? = null,
    val server: String? = null,
    val jmap: Boolean = false,
)

@Composable
private fun rememberAccountDetails(
    accountId: Long,
    viewModel: SignInAgainViewModel,
): AccountDetailsLoader {
    var loaded by remember(accountId) { mutableStateOf(AccountDetailsLoader()) }
    LaunchedEffect(accountId) { loaded = viewModel.detailsFor(accountId) }
    return loaded
}

/** No account details: for tests that don't need them. */
internal object NoAccountDetails : AccountDetailsCore {
    override suspend fun accountDetails(accountId: Long): AccountDetails? = null

    override suspend fun unsentCount(accountId: Long): Int = 0
}

@Composable
internal fun UpdatePasswordContent(
    username: String,
    server: String?,
    checking: Boolean,
    error: String?,
    onSave: (String) -> Unit,
    onDismiss: () -> Unit,
    jmap: Boolean = false,
) {
    // Not saveable: a password isn't kept in the saved state.
    var password by remember { mutableStateOf("") }
    // A pasted trailing line break is dropped; one inside can't be sent (#895 review).
    val toSave = password.trimEnd('\r', '\n')
    val unusable = toSave.any { it == '\r' || it == '\n' || it == '\u0000' }
    // A password is typed here, so no Recents thumbnail, screenshot or recording while it's shown (#2316): the
    // Activity's window through the request, and the dialog's own window, which doesn't follow it once shown.
    SecureWindowWhileShown()
    AlertDialog(
        onDismissRequest = { if (!checking) onDismiss() },
        properties = DialogProperties(securePolicy = SecureFlagPolicy.SecureOn),
        title = { Text(stringResource(R.string.update_password_title)) },
        text = {
            // Scrolls at large text with the keyboard open, so the long error isn't cut off (#1001, as #594).
            Column(Modifier.verticalScroll(rememberScrollState())) {
                Text(
                    if (server != null) {
                        stringResource(R.string.update_password_for_on, ltrIsolate(username), ltrIsolate(server))
                    } else {
                        stringResource(R.string.update_password_for, ltrIsolate(username))
                    },
                    style = MaterialTheme.typography.bodyMedium,
                )
                OutlinedTextField(
                    value = password,
                    onValueChange = { password = it },
                    // A JMAP account takes an API token as well (#1194).
                    label = {
                        Text(
                            stringResource(
                                if (jmap) R.string.setup_password_or_token else R.string.update_password_field,
                            ),
                        )
                    },
                    singleLine = true,
                    enabled = !checking,
                    visualTransformation = PasswordVisualTransformation(),
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                    modifier = Modifier.fillMaxWidth().padding(top = 12.dp).testTag("update-password-field"),
                )
                if (jmap) JmapTokenHint()
                val status =
                    when {
                        checking -> stringResource(R.string.update_password_checking)
                        unusable -> stringResource(R.string.update_password_line_break)
                        else -> error
                    }
                if (status != null) {
                    Text(
                        status,
                        style = MaterialTheme.typography.bodySmall,
                        color =
                            if (checking && !unusable) {
                                MaterialTheme.colorScheme.onSurfaceVariant
                            } else {
                                MaterialTheme.colorScheme.error
                            },
                        modifier = Modifier.padding(top = 8.dp).semantics { liveRegion = LiveRegionMode.Polite },
                    )
                }
            }
        },
        confirmButton = {
            TextButton(onClick = { onSave(toSave) }, enabled = !checking && toSave.isNotEmpty() && !unusable) {
                Text(stringResource(R.string.update_password_save))
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss, enabled = !checking) { Text(stringResource(R.string.accounts_cancel)) }
        },
    )
}

@Composable
internal fun SignInAgainContent(
    email: String,
    step: SignInAgainStep,
    canSignIn: Boolean,
    /** Only sending is signed out: mail still arrives (#766). */
    sendingOnly: Boolean = false,
    /** A password account: the action is Update password (#766). */
    password: Boolean = false,
    // Last, so callers can pass it as a trailing lambda.
    onSignIn: () -> Unit,
) {
    Surface(color = MaterialTheme.colorScheme.errorContainer, modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.padding(start = 16.dp, end = 8.dp, top = 12.dp, bottom = 4.dp)) {
            Text(
                stringResource(
                    when {
                        sendingOnly && password -> R.string.sign_in_again_banner_sending_password
                        sendingOnly -> R.string.sign_in_again_banner_sending
                        password -> R.string.sign_in_again_banner_password
                        else -> R.string.sign_in_again_banner
                    },
                    email,
                ),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onErrorContainer,
                modifier = Modifier.padding(end = 8.dp),
            )
            // A password account's progress shows in its dialog.
            val status =
                when (if (password) SignInAgainStep.IDLE else step) {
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
            if (canSignIn && (password || step != SignInAgainStep.CHECKING)) {
                // Still offered while waiting: a browser closed without finishing would otherwise leave no way on.
                TextButton(onClick = onSignIn) {
                    Text(
                        stringResource(if (password) R.string.update_password_title else R.string.sign_in_again_action),
                    )
                }
            }
        }
    }
}
