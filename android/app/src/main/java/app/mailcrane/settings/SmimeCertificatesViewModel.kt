package app.mailcrane.settings

import android.net.Uri
import androidx.annotation.StringRes
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.SmimeCertificate
import app.mailcrane.core.SmimeCertificateSource
import app.mailcrane.core.SmimeCertificatesCore
import app.mailcrane.core.SmimeFailure
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import javax.inject.Inject

/**
 * The password dialog, open while a picked file waits (#669). [attempt] counts the wrong passwords: the dialog's
 * field empties on each. [importing] while the core works: the buttons are off.
 */
data class SmimePasswordPrompt(
    val attempt: Int = 0,
    val wrongPassword: Boolean = false,
    val importing: Boolean = false,
)

/** A failure shown in a dialog: its [title] and the sentence with the next step ([text]). */
data class SmimeError(
    @param:StringRes val title: Int,
    @param:StringRes val text: Int,
)

/** What the snackbar says once: [seq] tells two of the same kind apart. */
data class SmimeNotice(
    val kind: Kind,
    val seq: Long,
) {
    enum class Kind { Imported, Updated, Removed, RemovedKeyLeft }
}

/**
 * The S/MIME certificates screen's state (#669). [certificates] is null until read, and lists the account's own
 * certificates only (a correspondent's are #668's). [accountId] is null with no account.
 */
data class SmimeCertificatesState(
    val accountId: Long? = null,
    val certificates: List<SmimeCertificate>? = null,
    val loadFailed: Boolean = false,
    val prompt: SmimePasswordPrompt? = null,
    val confirmRemove: SmimeCertificate? = null,
    /** The account [confirmRemove] was listed under: the one Remove acts on, whatever is selected by then. */
    val removeAccountId: Long? = null,
    val removing: Boolean = false,
    val error: SmimeError? = null,
    val notice: SmimeNotice? = null,
)

/**
 * Lists, imports and removes an account's own S/MIME certificates (#669) over #666's core calls. The picked file is
 * held only while its password dialog is open and is zeroed when it closes; the password is turned into bytes for
 * the one call and zeroed after it. Nothing here logs, and no password or key material reaches the state.
 */
@HiltViewModel
class SmimeCertificatesViewModel
    @Inject
    constructor(
        private val core: SmimeCertificatesCore,
        private val files: SmimeFileSource,
    ) : ViewModel() {
        private val mutableState = MutableStateFlow(SmimeCertificatesState())
        val state: StateFlow<SmimeCertificatesState> = mutableState.asStateFlow()

        /** The picked file while its password dialog is open; zeroed and dropped as it closes. */
        private var pendingFile: ByteArray? = null
        private var noticeSeq = 0L

        /** The accounts last offered: applied again when a password or remove dialog closes, as each holds one. */
        private var accountIds: List<Long>? = null

        /** A file picked before any account was known (the activity was recreated under the picker). */
        private var pendingUri: Uri? = null

        /** Counts list reads: only the newest one's result is shown, whatever order they finish in. */
        private var listSeq = 0L

        /** Whether a picked file is held: for tests, which check none outlives the import. */
        internal val holdsFile: Boolean get() = pendingFile != null

        /** The accounts the screen offers: keeps the chosen one while it exists, else takes the first. */
        fun setAccounts(ids: List<Long>) {
            accountIds = ids
            // A remove not yet confirmed for an account that has gone has nothing left to remove.
            mutableState.update {
                if (it.confirmRemove != null && !it.removing && it.removeAccountId !in ids) {
                    it.copy(confirmRemove = null, removeAccountId = null)
                } else {
                    it
                }
            }
            val current = mutableState.value.accountId
            val next = current?.takeIf { it in ids } ?: ids.firstOrNull()
            if (next != current || (next != null && mutableState.value.certificates == null)) selectAccount(next)
            if (mutableState.value.accountId != null) {
                pendingUri?.let { uri ->
                    pendingUri = null
                    filePicked(uri)
                }
            }
        }

        /** Switches account, unless a password or remove dialog is open: it is for the account it opened under. */
        fun selectAccount(id: Long?) {
            if (mutableState.value.prompt != null || mutableState.value.confirmRemove != null) return
            mutableState.update { it.copy(accountId = id, certificates = null, loadFailed = false) }
            if (id != null) reload(id)
        }

        fun retry() {
            mutableState.value.accountId?.let(::reload)
        }

        private fun reload(accountId: Long) {
            val seq = ++listSeq
            viewModelScope.launch {
                val listed =
                    try {
                        core.list(accountId).filter { it.source == SmimeCertificateSource.OWN }
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (_: Exception) {
                        // A failure code, or a fault in the bindings: either way the list can't be read now.
                        null
                    }
                mutableState.update {
                    if (it.accountId != accountId || seq != listSeq) {
                        it
                    } else {
                        it.copy(certificates = listed ?: it.certificates, loadFailed = listed == null)
                    }
                }
            }
        }

        /** The picker returned [uri]: read it once, then ask for its password. */
        fun filePicked(uri: Uri) {
            if (mutableState.value.prompt != null) return
            if (mutableState.value.accountId == null) {
                // The page is new and its accounts not set yet: the file is read once they are.
                pendingUri = uri
                return
            }
            viewModelScope.launch {
                val read =
                    try {
                        files.read(uri)
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (_: Exception) {
                        SmimeFileRead.Unreadable
                    }
                when (read) {
                    is SmimeFileRead.Bytes -> {
                        dropFile()
                        pendingFile = read.bytes
                        mutableState.update { it.copy(prompt = SmimePasswordPrompt()) }
                    }
                    SmimeFileRead.TooBig -> importFailed(R.string.smime_file_too_big)
                    SmimeFileRead.Unreadable -> importFailed(R.string.smime_file_unreadable)
                }
            }
        }

        /** Imports the waiting file with [password] (empty for none). */
        fun import(password: String) {
            val file = pendingFile ?: return
            val start = mutableState.value
            val accountId = start.accountId ?: return
            val prompt = start.prompt ?: return
            if (prompt.importing) return
            mutableState.update { it.copy(prompt = prompt.copy(importing = true)) }
            val known =
                start.certificates
                    .orEmpty()
                    .map { it.fingerprint }
                    .toSet()
            viewModelScope.launch {
                val secret = password.encodeToByteArray()
                try {
                    val imported = core.import(accountId, file, secret)
                    dropFile()
                    val kind =
                        if (imported.fingerprint in known) SmimeNotice.Kind.Updated else SmimeNotice.Kind.Imported
                    mutableState.update { it.copy(prompt = null, notice = notice(kind)) }
                    reload(accountId)
                    applyAccounts()
                } catch (_: SmimeFailure.WrongPassword) {
                    // The dialog stays, with the file, and its field empties.
                    mutableState.update {
                        it.copy(prompt = prompt.copy(attempt = prompt.attempt + 1, wrongPassword = true))
                    }
                } catch (failure: SmimeFailure) {
                    dropFile()
                    mutableState.update { it.copy(prompt = null) }
                    importFailed(smimeFailureText(failure))
                    applyAccounts()
                } catch (cancelled: CancellationException) {
                    dropFile()
                    throw cancelled
                } catch (_: Exception) {
                    // A fault in the bindings (a panic comes as InternalException): its message is never shown.
                    dropFile()
                    mutableState.update { it.copy(prompt = null) }
                    importFailed(R.string.smime_unexpected)
                    applyAccounts()
                } finally {
                    secret.fill(0)
                }
            }
        }

        /** The password dialog was cancelled: the file goes. */
        fun cancelImport() {
            if (mutableState.value.prompt?.importing == true) return
            dropFile()
            mutableState.update { it.copy(prompt = null) }
            applyAccounts()
        }

        fun askRemove(certificate: SmimeCertificate) {
            mutableState.update {
                if (it.accountId == null) it else it.copy(confirmRemove = certificate, removeAccountId = it.accountId)
            }
        }

        fun cancelRemove() {
            if (mutableState.value.removing) return
            mutableState.update { it.copy(confirmRemove = null, removeAccountId = null) }
            applyAccounts()
        }

        fun confirmRemove() {
            val start = mutableState.value
            val certificate = start.confirmRemove ?: return
            val accountId = start.removeAccountId ?: return
            if (start.removing) return
            mutableState.update { it.copy(removing = true) }
            viewModelScope.launch {
                val outcome: SmimeCertificatesState.() -> SmimeCertificatesState =
                    try {
                        // False: someone else removed it first; the list is read again below.
                        if (core.remove(accountId, certificate.fingerprint)) {
                            { copy(notice = notice(SmimeNotice.Kind.Removed)) }
                        } else {
                            { this }
                        }
                    } catch (failure: SmimeFailure) {
                        if (failure.isKeyFailure()) {
                            // The core deletes the row first, so it is gone; the key's alias goes at the next
                            // start's sweep.
                            { copy(notice = notice(SmimeNotice.Kind.RemovedKeyLeft)) }
                        } else {
                            { copy(error = SmimeError(R.string.smime_remove_failed_title, smimeFailureText(failure))) }
                        }
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (_: Exception) {
                        // A fault in the bindings (a panic comes as InternalException): its message is never shown.
                        { copy(error = SmimeError(R.string.smime_remove_failed_title, R.string.smime_unexpected)) }
                    }
                mutableState.update {
                    it
                        .copy(
                            confirmRemove = null,
                            removeAccountId = null,
                            removing = false,
                        ).outcome()
                }
                if (mutableState.value.accountId == accountId) reload(accountId)
                applyAccounts()
            }
        }

        fun errorShown() {
            mutableState.update { it.copy(error = null) }
        }

        fun noticeShown(shown: SmimeNotice) {
            mutableState.update { if (it.notice == shown) it.copy(notice = null) else it }
        }

        override fun onCleared() {
            dropFile()
        }

        private fun importFailed(
            @StringRes text: Int,
        ) {
            mutableState.update { it.copy(error = SmimeError(R.string.smime_import_failed_title, text)) }
        }

        /** An account change that came while the dialog was open, taken now that it has closed. */
        private fun applyAccounts() {
            accountIds?.let(::setAccounts)
        }

        private fun notice(kind: SmimeNotice.Kind) = SmimeNotice(kind, ++noticeSeq)

        private fun dropFile() {
            pendingFile?.fill(0)
            pendingFile = null
        }
    }

/** The keystore codes: from a remove, the row is already gone and only the key was left behind. */
private fun SmimeFailure.isKeyFailure(): Boolean =
    when (this) {
        is SmimeFailure.KeyStore,
        is SmimeFailure.KeyInvalidated,
        is SmimeFailure.AuthenticationRequired,
        is SmimeFailure.KeyUnsupported,
        -> true
        // No else: a new code has to say which side it is on.
        is SmimeFailure.WrongPassword,
        is SmimeFailure.Malformed,
        is SmimeFailure.LegacyCipher,
        is SmimeFailure.OverLimit,
        is SmimeFailure.NoKey,
        is SmimeFailure.NoMatchingCertificate,
        is SmimeFailure.UnsupportedKey,
        is SmimeFailure.BadCertificate,
        is SmimeFailure.Unusable,
        is SmimeFailure.WeakKey,
        is SmimeFailure.NotATestKey,
        is SmimeFailure.NoAccount,
        is SmimeFailure.Storage,
        -> false
    }

/**
 * The sentence, with its next step, for each of the core's S/MIME failure codes (#669, P1). No `else`: a new code
 * fails the build until it has its words.
 */
@StringRes
fun smimeFailureText(failure: SmimeFailure): Int =
    when (failure) {
        is SmimeFailure.WrongPassword -> R.string.smime_failure_wrong_password
        is SmimeFailure.Malformed -> R.string.smime_failure_malformed
        is SmimeFailure.LegacyCipher -> R.string.smime_failure_legacy_cipher
        is SmimeFailure.OverLimit -> R.string.smime_failure_over_limit
        is SmimeFailure.NoKey -> R.string.smime_failure_no_key
        is SmimeFailure.NoMatchingCertificate -> R.string.smime_failure_no_matching_certificate
        is SmimeFailure.UnsupportedKey -> R.string.smime_failure_unsupported_key
        is SmimeFailure.BadCertificate -> R.string.smime_failure_bad_certificate
        is SmimeFailure.Unusable -> R.string.smime_failure_unusable
        is SmimeFailure.WeakKey -> R.string.smime_failure_weak_key
        is SmimeFailure.NotATestKey -> R.string.smime_failure_not_a_test_key
        is SmimeFailure.NoAccount -> R.string.smime_failure_no_account
        is SmimeFailure.KeyInvalidated -> R.string.smime_failure_key_invalidated
        is SmimeFailure.AuthenticationRequired -> R.string.smime_failure_authentication_required
        is SmimeFailure.KeyUnsupported -> R.string.smime_failure_key_unsupported
        is SmimeFailure.KeyStore -> R.string.smime_failure_key_store
        is SmimeFailure.Storage -> R.string.smime_failure_storage
    }
