package app.mailcrane.settings

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.fragment.app.FragmentActivity
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.PgpFailure
import app.mailcrane.core.PgpKeysCore
import app.mailcrane.security.AppLock
import app.mailcrane.security.DeviceAuth
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlin.random.Random

internal const val PGP_ENCRYPTION_TAG = "pgp-encryption"
internal const val PGP_SCREEN_LOCK_FAILED_TAG = "pgp-screen-lock-failed"
internal const val PGP_SCREEN_LOCK_NO_DEVICE_LOCK_TAG = "pgp-screen-lock-no-device-lock"

/** Search keys for the account page's two switches (#529); the core stores both, so no app storage key. */
internal const val PGP_PREFER_ENCRYPT_KEY = "pgp_prefer_encrypt"
internal const val PGP_SCREEN_LOCK_KEY = "pgp_screen_lock"

/**
 * An account's two OpenPGP settings (#529): "Prefer encryption" (the Autocrypt prefer-encrypt=mutual it announces)
 * and "Require screen lock to decrypt". Null while unread, or when they can't be read: the row is then hidden.
 * [screenLockBusy] while the keys are re-wrapped; [screenLockNoDeviceLock] when it was turned on with no lock screen set;
 * [auth] asks the screen for the device unlock.
 */
data class PgpEncryptionState(
    val preferEncrypt: Boolean? = null,
    val screenLock: Boolean? = null,
    val screenLockBusy: Boolean = false,
    val screenLockFailed: Boolean = false,
    val screenLockNoDeviceLock: Boolean = false,
    val auth: PgpAuthRequest? = null,
)

@HiltViewModel(assistedFactory = PgpEncryptionViewModel.Factory::class)
class PgpEncryptionViewModel
    @AssistedInject
    constructor(
        private val core: PgpKeysCore,
        val appLock: AppLock,
        @Assisted private val accountId: Long,
    ) : ViewModel() {
        @AssistedFactory
        interface Factory {
            fun create(accountId: Long): PgpEncryptionViewModel
        }

        private val mutableState = MutableStateFlow(PgpEncryptionState())
        val state: StateFlow<PgpEncryptionState> = mutableState.asStateFlow()

        /** The screen-lock value waiting on the device unlock, or null. */
        private var waiting: Boolean? = null

        // Random start, as in PgpKeysViewModel: the composable's saved last request must not match a new one.
        private var authSeq = Random.nextLong(0L, Long.MAX_VALUE / 2)

        /** Prefer-encryption writes, one at a time, so the last tap is the value the core keeps. */
        private val preferWrites = Mutex()

        /** The prefer-encryption value the core holds, as far as this view model knows. */
        private var preferSaved: Boolean? = null

        init {
            viewModelScope.launch {
                val prefer = read { core.getPreferEncrypt(accountId) }
                preferSaved = prefer
                val lock = read { core.getScreenLock(accountId) }
                mutableState.update { it.copy(preferEncrypt = prefer, screenLock = lock) }
            }
        }

        /**
         * Saved at once; set back if it can't be. Quick taps queue: each write saves the switch's value when its turn
         * comes, so the core ends with what the switch shows, whichever order the calls would have finished in.
         */
        fun setPreferEncrypt(prefer: Boolean) {
            val before = mutableState.value.preferEncrypt ?: return
            if (prefer == before) return
            mutableState.update { it.copy(preferEncrypt = prefer) }
            viewModelScope.launch {
                preferWrites.withLock {
                    val want = mutableState.value.preferEncrypt ?: return@withLock
                    val saved = preferSaved
                    if (want == saved) return@withLock
                    try {
                        core.setPreferEncrypt(accountId, want)
                        preferSaved = want
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        mutableState.update {
                            if (it.preferEncrypt == want && saved != null) it.copy(preferEncrypt = saved) else it
                        }
                    }
                }
            }
        }

        /**
         * Re-wraps the account's keys for [require]. The switch moves only once that is done: a cancelled unlock, or a
         * failure, leaves the setting as it was (#529). Turning it on needs a lock screen ([deviceLockSet]).
         */
        fun setScreenLock(
            require: Boolean,
            deviceLockSet: Boolean,
        ) {
            val current = mutableState.value
            if (current.screenLock == null || current.screenLockBusy || current.screenLock == require) return
            if (require && !deviceLockSet) {
                // With no lock screen the phone can't make a key that needs one, so Create and Import would fail.
                mutableState.update { it.copy(screenLockFailed = false, screenLockNoDeviceLock = true) }
                return
            }
            mutableState.update {
                it.copy(screenLockBusy = true, screenLockFailed = false, screenLockNoDeviceLock = false)
            }
            run(require, retried = false)
        }

        /** The device unlock finished: on success the waiting change is tried again; on cancel nothing changes. */
        fun authDone(ok: Boolean) {
            val require = waiting ?: return
            waiting = null
            mutableState.update { it.copy(auth = null) }
            if (ok) {
                run(require, retried = true)
            } else {
                mutableState.update { it.copy(screenLockBusy = false) }
            }
        }

        /** The phone has no unlock to ask for: the change can't be made. */
        fun authUnavailable() {
            if (waiting == null) return
            waiting = null
            mutableState.update { it.copy(auth = null, screenLockBusy = false, screenLockFailed = true) }
        }

        /** One retry after the unlock ([retried]): a key that still refuses would otherwise ask again and again. */
        private fun run(
            require: Boolean,
            retried: Boolean,
        ) {
            viewModelScope.launch {
                try {
                    core.setScreenLock(accountId, require)
                    mutableState.update { it.copy(screenLock = require, screenLockBusy = false) }
                } catch (e: CancellationException) {
                    throw e
                } catch (_: PgpFailure.AuthenticationRequired) {
                    if (retried) {
                        mutableState.update { it.copy(screenLockBusy = false, screenLockFailed = true) }
                        return@launch
                    }
                    waiting = require
                    authSeq += 1
                    mutableState.update { it.copy(auth = PgpAuthRequest(authSeq)) }
                } catch (_: Exception) {
                    mutableState.update { it.copy(screenLockBusy = false, screenLockFailed = true) }
                }
            }
        }

        private suspend fun <T> read(call: suspend () -> T): T? =
            try {
                call()
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                // PgpFailure, SettingsFailure or a UniFFI internal error: that row stays hidden, never a crash.
                null
            }
    }

/** The "Encryption" section of account [accountId]'s page (#529), shown only behind the crypto flag. */
@Composable
fun PgpEncryptionSection(
    accountId: Long,
    viewModel: PgpEncryptionViewModel =
        hiltViewModel<PgpEncryptionViewModel, PgpEncryptionViewModel.Factory>(
            key = "pgp-encryption-$accountId",
            creationCallback = { factory -> factory.create(accountId) },
        ),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val context = LocalContext.current
    val unlockTitle = stringResource(R.string.pgp_unlock_title)
    var authSeq by rememberSaveable { mutableLongStateOf(0L) }
    LaunchedEffect(state.auth) {
        val auth = state.auth ?: return@LaunchedEffect
        if (auth.seq == authSeq) return@LaunchedEffect
        authSeq = auth.seq
        val activity = context as? FragmentActivity
        if (activity == null || !DeviceAuth.available(context)) {
            viewModel.authUnavailable()
            return@LaunchedEffect
        }
        viewModel.appLock.beginAuthentication()
        DeviceAuth.prompt(activity, unlockTitle) { ok ->
            viewModel.appLock.endAuthentication(ok)
            viewModel.authDone(ok)
        }
    }
    PgpEncryptionContent(state, viewModel::setPreferEncrypt) { require ->
        viewModel.setScreenLock(require, deviceLockSet = DeviceAuth.available(context))
    }
}

/** The section's rows; nothing when neither setting could be read. */
@Composable
internal fun PgpEncryptionContent(
    state: PgpEncryptionState,
    onPreferEncrypt: (Boolean) -> Unit,
    onScreenLock: (Boolean) -> Unit,
) {
    if (state.preferEncrypt == null && state.screenLock == null) return
    Column(Modifier.fillMaxWidth().testTag(PGP_ENCRYPTION_TAG)) {
        SectionHeading(R.string.pgp_encryption_header)
        state.preferEncrypt?.let { prefer ->
            SwitchRow(R.string.pgp_prefer_encrypt, R.string.pgp_prefer_encrypt_summary, prefer, onPreferEncrypt)
        }
        state.screenLock?.let { lock ->
            // Null while the keys are re-wrapped: the switch shows it is working and takes no second tap.
            SwitchRow(
                R.string.pgp_screen_lock,
                R.string.pgp_screen_lock_summary,
                lock.takeUnless { state.screenLockBusy },
                onScreenLock,
            )
        }
        if (state.screenLockNoDeviceLock) {
            Text(
                stringResource(R.string.pgp_unlock_unavailable),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.error,
                modifier =
                    Modifier
                        .padding(horizontal = 16.dp)
                        .testTag(PGP_SCREEN_LOCK_NO_DEVICE_LOCK_TAG)
                        .semantics { liveRegion = LiveRegionMode.Polite },
            )
        }
        if (state.screenLockFailed) {
            Text(
                stringResource(R.string.pgp_screen_lock_failed),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.error,
                modifier =
                    Modifier
                        .padding(horizontal = 16.dp)
                        .testTag(PGP_SCREEN_LOCK_FAILED_TAG)
                        .semantics { liveRegion = LiveRegionMode.Polite },
            )
        }
    }
}
