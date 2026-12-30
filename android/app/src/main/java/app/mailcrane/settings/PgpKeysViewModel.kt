package app.mailcrane.settings

import android.net.Uri
import android.os.Build
import androidx.annotation.StringRes
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.PgpFailure
import app.mailcrane.core.PgpKeyEntry
import app.mailcrane.core.PgpKeyPreview
import app.mailcrane.core.PgpKeySource
import app.mailcrane.core.PgpKeysCore
import app.mailcrane.core.PgpPeerKey
import app.mailcrane.core.PgpSecretKind
import app.mailcrane.core.PgpSecretState
import app.mailcrane.security.AppLock
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import javax.inject.Inject
import kotlin.random.Random

/** How many contacts' keys one page reads (the core takes 1 to 200). */
internal const val PGP_PEER_PAGE = 100

/** The shortest and longest new passphrase for a secret-key export, in UTF-8 bytes (the core's own limits). */
internal const val PGP_PASSPHRASE_MIN_BYTES = 8
internal const val PGP_PASSPHRASE_MAX_BYTES = 1024

/** The dialog open on the keys screen (#529). Each holds what its buttons act on, never a passphrase. */
sealed interface PgpDialog {
    /** Create a key for the account's own [address]. */
    data class Create(
        val accountId: Long,
        val address: String,
        val displayName: String,
    ) : PgpDialog

    /**
     * The picked file's keys before they are imported. [attempt] counts the passphrases tried: the field empties on
     * each. [needsPassphrase] when a secret key in it is locked.
     */
    data class Import(
        val accountId: Long,
        val keys: List<PgpKeyPreview>,
        val needsPassphrase: Boolean,
        val attempt: Int = 0,
        val wrongPassphrase: Boolean = false,
    ) : PgpDialog

    /** Delete [key], public and secret. */
    data class Delete(
        val key: PgpKeyEntry,
    ) : PgpDialog

    /**
     * Export [key]'s secret part, locked with a new passphrase typed twice. [problem] says why the last try wasn't
     * taken; [attempt] empties both fields after it.
     */
    data class ExportSecret(
        val key: PgpKeyEntry,
        val attempt: Int = 0,
        @param:StringRes val problem: Int? = null,
    ) : PgpDialog

    /** Remove the secret keys this device can't unlock, keeping their public keys. */
    data class RemoveUnusable(
        val count: Int,
    ) : PgpDialog
}

/** A failure shown in a dialog: its [title] and the sentence with the next step ([text]). */
data class PgpError(
    @param:StringRes val title: Int,
    @param:StringRes val text: Int,
)

/** What the snackbar says once: [seq] tells two of the same kind apart; [count] for the plurals. */
data class PgpNotice(
    val kind: Kind,
    val seq: Long,
    val count: Int = 0,
) {
    enum class Kind { Created, Imported, Deleted, Saved, RemovedUnusable, Acknowledged, ChangedAgain }
}

/** The screen should open the system's "save as" for a file named [fileName]; the bytes stay in the view model. */
data class PgpSaveRequest(
    val fileName: String,
    val seq: Long,
)

/** The screen should offer [armored], a public key, to other apps. */
data class PgpShareRequest(
    val armored: String,
    val seq: Long,
)

/** The screen should show the device unlock: the call that needs it waits for [PgpKeysViewModel.authDone]. */
data class PgpAuthRequest(
    val seq: Long,
)

/**
 * The OpenPGP keys screen's state (#529 part a). [keys] is every stored key, null until read; the screen shows the
 * selected account's own and the imported public ones. [peers] are the account's contacts' keys, read a page at a
 * time.
 */
data class PgpKeysState(
    val accountId: Long? = null,
    val keys: List<PgpKeyEntry>? = null,
    val loadFailed: Boolean = false,
    val unusable: Int = 0,
    val peers: List<PgpPeerKey>? = null,
    val peersMore: Boolean = false,
    val peersLoading: Boolean = false,
    val peersFailed: Boolean = false,
    val testKeysOnly: Boolean = false,
    val dialog: PgpDialog? = null,
    /** A core call is running: every button that starts another is off. */
    val busy: Boolean = false,
    val error: PgpError? = null,
    val notice: PgpNotice? = null,
    val save: PgpSaveRequest? = null,
    val share: PgpShareRequest? = null,
    val auth: PgpAuthRequest? = null,
)

/** The selected account's own keys: those with a secret part, the account's or no account's. */
fun PgpKeysState.myKeys(): List<PgpKeyEntry> =
    keys.orEmpty().filter { it.secret != PgpSecretState.NONE && (it.accountId == null || it.accountId == accountId) }

/**
 * The public keys without a secret part: a correspondent's key imported from a file, or one of the user's whose secret
 * part was removed. Like [myKeys], those made or imported for another account stay on that account's list.
 */
fun PgpKeysState.importedPublicKeys(): List<PgpKeyEntry> =
    keys.orEmpty().filter { it.secret == PgpSecretState.NONE && (it.accountId == null || it.accountId == accountId) }

/** The longest armored public key shared as text: well under the binder transaction limit. */
internal const val PGP_SHARE_CAP = 100_000

/**
 * Creates, imports, exports and deletes OpenPGP keys, and lists the contacts' keys (#529 part a), over #2030's core
 * calls. A picked file is held only while its dialog is open, an export only until it is written, and both are zeroed
 * then; a passphrase is turned into bytes for the one call (and its retry after the device unlock) and zeroed after.
 * None reaches the state, the saved state or the log: nothing here logs.
 */
@HiltViewModel
class PgpKeysViewModel
    @Inject
    constructor(
        private val core: PgpKeysCore,
        private val files: PgpKeyFiles,
        /** Told while the device unlock is open, so coming back from it doesn't count as leaving the app. */
        val appLock: AppLock,
    ) : ViewModel() {
        private val mutableState = MutableStateFlow(PgpKeysState(testKeysOnly = readTestKeysOnly()))
        val state: StateFlow<PgpKeysState> = mutableState.asStateFlow()

        /** The picked file while its import dialog is open; zeroed and dropped as it closes. */
        private var pendingImport: ByteArray? = null

        /** An exported key waiting for the "save as" to return; zeroed once written or cancelled. */
        private var pendingSave: ByteArray? = null

        /** The call waiting for the device unlock, with what it holds. */
        private var waiting: Op? = null

        private var accounts: List<AccountSummary>? = null
        private var pendingUri: Uri? = null

        // Random start: the screen remembers the last request it acted on across process death (rememberSaveable),
        // and a new view model counting from 0 again could repeat that number and be skipped.
        private var seq = Random.nextLong(0L, Long.MAX_VALUE / 2)
        private var listSeq = 0L
        private var peerSeq = 0L

        /** Where the last contacts' keys load started: Try again repeats it, so a failed refresh starts over. */
        private var peersAfter: PgpPeerKey? = null

        /** Whether a picked file or an export is held: for tests, which check none outlives its dialog. */
        internal val holdsSecrets: Boolean get() = pendingImport != null || pendingSave != null || waiting != null

        /**
         * One core call that may need the device unlock: [run] again after it, once only ([retried]), [release] once it
         * is over.
         */
        private class Op(
            @param:StringRes val title: Int,
            val run: suspend () -> Unit,
            val release: () -> Unit = {},
            val onFailure: () -> Unit = {},
        ) {
            var retried = false
        }

        private fun readTestKeysOnly(): Boolean =
            try {
                core.testKeysOnly()
            } catch (_: Exception) {
                false
            }

        /** The accounts the screen offers: keeps the chosen one while it exists, else takes the first. */
        fun setAccounts(list: List<AccountSummary>) {
            accounts = list
            val ids = list.map { it.id }
            val current = mutableState.value.accountId
            val next = current?.takeIf { it in ids } ?: ids.firstOrNull()
            if (next != current || (next != null && mutableState.value.keys == null)) selectAccount(next)
            val now = mutableState.value
            // A file picked before the page was ready is read now: the screen calls this again whenever a dialog
            // closes or a call ends, so one waiting on those is read then.
            if (now.accountId != null && now.dialog == null && !now.busy) {
                pendingUri?.let { uri ->
                    pendingUri = null
                    filePicked(uri)
                }
            }
        }

        /** Switches account, unless a dialog is open or a call runs: each is for the account it started under. */
        fun selectAccount(id: Long?) {
            val now = mutableState.value
            if (now.dialog != null || now.busy) return
            mutableState.update { it.copy(accountId = id, peers = null, peersMore = false, peersFailed = false) }
            if (id != null) reload(id)
        }

        fun retry() {
            mutableState.value.accountId?.let(::reload)
        }

        private fun reload(accountId: Long) {
            val mine = ++listSeq
            viewModelScope.launch {
                val listed =
                    try {
                        core.listKeys()
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (_: Exception) {
                        null
                    }
                val unusable =
                    try {
                        core.unusableSecretKeyCount()
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (_: Exception) {
                        0
                    }
                mutableState.update {
                    if (it.accountId != accountId || mine != listSeq) {
                        it
                    } else {
                        it.copy(keys = listed ?: it.keys, loadFailed = listed == null, unusable = unusable)
                    }
                }
            }
            loadPeers(accountId, after = null)
        }

        /** The next page of contacts' keys. */
        fun morePeers() {
            val now = mutableState.value
            val accountId = now.accountId ?: return
            if (now.peersLoading || !now.peersMore) return
            loadPeers(accountId, after = now.peers?.lastOrNull())
        }

        private fun loadPeers(
            accountId: Long,
            after: PgpPeerKey?,
        ) {
            val mine = ++peerSeq
            peersAfter = after
            mutableState.update { it.copy(peersLoading = true) }
            viewModelScope.launch {
                val page =
                    try {
                        core.listPeerKeys(accountId, after?.addr, after?.source == PgpKeySource.GOSSIP, PGP_PEER_PAGE)
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (_: Exception) {
                        null
                    }
                mutableState.update {
                    when {
                        it.accountId != accountId || mine != peerSeq -> it
                        page == null -> it.copy(peersLoading = false, peersFailed = true)
                        else ->
                            it.copy(
                                peers = if (after == null) page else it.peers.orEmpty() + page,
                                peersMore = page.size >= PGP_PEER_PAGE,
                                peersLoading = false,
                                peersFailed = false,
                            )
                    }
                }
            }
        }

        fun retryPeers() {
            val now = mutableState.value
            val accountId = now.accountId ?: return
            loadPeers(accountId, after = peersAfter)
        }

        // Create.

        fun askCreate() {
            val now = mutableState.value
            val account = accounts?.firstOrNull { it.id == now.accountId } ?: return
            if (now.dialog != null || now.busy) return
            mutableState.update { it.copy(dialog = PgpDialog.Create(account.id, account.email, account.displayName)) }
        }

        fun confirmCreate() {
            val dialog = mutableState.value.dialog as? PgpDialog.Create ?: return
            start(
                Op(R.string.pgp_create_failed_title, run = {
                    core.generate(dialog.accountId, dialog.address, dialog.displayName)
                    closeWith(PgpNotice.Kind.Created)
                }),
            )
        }

        // Import.

        /** The picker returned [uri]: read it once, then show its keys. */
        fun filePicked(uri: Uri) {
            val now = mutableState.value
            val accountId = now.accountId
            if (accountId == null || now.dialog != null || now.busy) {
                // The page is new and its accounts not set yet, or a dialog or call is in the way: the file is read
                // once they are set, or it is over (setAccounts).
                pendingUri = uri
                return
            }
            mutableState.update { it.copy(busy = true) }
            viewModelScope.launch {
                val read =
                    try {
                        files.read(uri)
                    } catch (cancelled: CancellationException) {
                        mutableState.update { it.copy(busy = false) }
                        throw cancelled
                    } catch (_: Exception) {
                        SmimeFileRead.Unreadable
                    }
                when (read) {
                    is SmimeFileRead.Bytes -> preview(accountId, read.bytes)
                    SmimeFileRead.TooBig -> failed(R.string.pgp_import_failed_title, R.string.pgp_file_too_big)
                    SmimeFileRead.Unreadable -> failed(R.string.pgp_import_failed_title, R.string.pgp_file_unreadable)
                }
            }
        }

        private suspend fun preview(
            accountId: Long,
            bytes: ByteArray,
        ) {
            val keys =
                try {
                    core.preview(bytes)
                } catch (failure: PgpFailure) {
                    bytes.fill(0)
                    failed(R.string.pgp_import_failed_title, pgpFailureText(failure))
                    return
                } catch (cancelled: CancellationException) {
                    bytes.fill(0)
                    mutableState.update { it.copy(busy = false) }
                    throw cancelled
                } catch (_: Exception) {
                    bytes.fill(0)
                    failed(R.string.pgp_import_failed_title, R.string.pgp_failure_internal)
                    return
                }
            dropImport()
            pendingImport = bytes
            val locked = keys.any { it.secret == PgpSecretKind.LOCKED }
            mutableState.update { it.copy(busy = false, dialog = PgpDialog.Import(accountId, keys, locked)) }
        }

        /** Imports the waiting file, a locked secret key opened with [passphrase] (ignored when none is locked). */
        fun import(passphrase: String) {
            val dialog = mutableState.value.dialog as? PgpDialog.Import ?: return
            val data = pendingImport ?: return
            if (mutableState.value.busy) return
            val secret = if (dialog.needsPassphrase) passphrase.encodeToByteArray() else null
            start(
                Op(
                    R.string.pgp_import_failed_title,
                    run = {
                        try {
                            val imported = core.import(dialog.accountId, data, secret)
                            dropImport()
                            closeWith(PgpNotice.Kind.Imported, imported.size)
                        } catch (_: PgpFailure.WrongPassphrase) {
                            // The dialog stays, with the file, and its field empties.
                            againWithPassphrase(dialog, wrong = true)
                        } catch (_: PgpFailure.PassphraseRequired) {
                            // A lock the preview didn't show: ask for it now.
                            againWithPassphrase(dialog, wrong = false)
                        } catch (_: PgpFailure.PassphraseEmpty) {
                            againWithPassphrase(dialog, wrong = false)
                        }
                    },
                    release = { secret?.fill(0) },
                    onFailure = ::dropImport,
                ),
            )
        }

        private fun againWithPassphrase(
            dialog: PgpDialog.Import,
            wrong: Boolean,
        ) {
            mutableState.update {
                it.copy(
                    dialog =
                        dialog.copy(needsPassphrase = true, attempt = dialog.attempt + 1, wrongPassphrase = wrong),
                )
            }
        }

        // Export.

        fun savePublic(key: PgpKeyEntry) {
            start(
                Op(R.string.pgp_export_failed_title, run = {
                    val armored = core.exportPublic(key.fingerprint)
                    dropSave()
                    pendingSave = armored.encodeToByteArray()
                    mutableState.update { it.copy(save = PgpSaveRequest(pgpFileName(key, secret = false), ++seq)) }
                }),
            )
        }

        fun sharePublic(key: PgpKeyEntry) {
            start(
                Op(R.string.pgp_export_failed_title, run = {
                    val armored = core.exportPublic(key.fingerprint)
                    if (armored.length > PGP_SHARE_CAP) {
                        // Too big for a share as text (the binder limit): saving it as a file still works.
                        mutableState.update {
                            it.copy(error = PgpError(R.string.pgp_share_failed_title, R.string.pgp_share_too_big))
                        }
                    } else {
                        mutableState.update { it.copy(share = PgpShareRequest(armored, ++seq)) }
                    }
                }),
            )
        }

        fun shareShown(shown: PgpShareRequest) {
            mutableState.update { if (it.share == shown) it.copy(share = null) else it }
        }

        /** The share sheet couldn't be opened: no app for it, or the system refused the key. */
        fun shareFailed(shown: PgpShareRequest) {
            mutableState.update {
                if (it.share == shown) {
                    it.copy(share = null, error = PgpError(R.string.pgp_share_failed_title, R.string.pgp_share_failed))
                } else {
                    it
                }
            }
        }

        fun askExportSecret(key: PgpKeyEntry) {
            val now = mutableState.value
            if (now.dialog != null || now.busy) return
            mutableState.update { it.copy(dialog = PgpDialog.ExportSecret(key)) }
        }

        /** Exports the secret key locked with [passphrase], which [repeat] must match. */
        fun exportSecret(
            passphrase: String,
            repeat: String,
        ) {
            val dialog = mutableState.value.dialog as? PgpDialog.ExportSecret ?: return
            if (mutableState.value.busy) return
            if (passphrase != repeat) return exportProblem(dialog, R.string.pgp_passphrase_mismatch)
            val secret = passphrase.encodeToByteArray()
            when {
                secret.size < PGP_PASSPHRASE_MIN_BYTES -> {
                    secret.fill(0)
                    return exportProblem(dialog, R.string.pgp_failure_passphrase_too_short)
                }
                secret.size > PGP_PASSPHRASE_MAX_BYTES -> {
                    secret.fill(0)
                    return exportProblem(dialog, R.string.pgp_failure_passphrase_too_long)
                }
            }
            start(
                Op(
                    R.string.pgp_export_failed_title,
                    run = {
                        val locked = core.exportSecret(dialog.key.fingerprint, secret)
                        dropSave()
                        pendingSave = locked
                        mutableState.update {
                            it.copy(dialog = null, save = PgpSaveRequest(pgpFileName(dialog.key, secret = true), ++seq))
                        }
                    },
                    release = { secret.fill(0) },
                ),
            )
        }

        private fun exportProblem(
            dialog: PgpDialog.ExportSecret,
            @StringRes problem: Int,
        ) {
            mutableState.update { it.copy(dialog = dialog.copy(attempt = dialog.attempt + 1, problem = problem)) }
        }

        /** The "save as" returned [uri], or null when it was cancelled: the export is written, then zeroed. */
        fun saveTo(uri: Uri?) {
            val request = mutableState.value.save
            val bytes = pendingSave
            if (request == null || bytes == null) {
                // Nothing to write: the app was closed while the "save as" was open, and the key went with it. The
                // screen says the key wasn't saved.
                if (uri != null) {
                    // Only an empty document goes (#2969): it may be one the user chose to replace, which stays.
                    viewModelScope.launch { discardIf(uri) { files.isEmpty(uri) } }
                    mutableState.update {
                        it.copy(save = null, error = PgpError(R.string.pgp_save_failed_title, R.string.pgp_save_lost))
                    }
                } else if (request != null) {
                    mutableState.update { if (it.save == request) it.copy(save = null) else it }
                }
                return
            }
            mutableState.update { if (it.save == request) it.copy(save = null) else it }
            pendingSave = null
            if (uri == null) {
                bytes.fill(0)
                return
            }
            viewModelScope.launch {
                // To its end even when the screen is left meanwhile (#2969 review), so no new file is left empty.
                val ok =
                    withContext(NonCancellable) {
                        // Asked before the write: only the picker's new, empty document may go after a failure.
                        var wasEmpty = false
                        val written =
                            try {
                                wasEmpty = files.isEmpty(uri)
                                files.write(uri, bytes)
                            } catch (cancelled: CancellationException) {
                                throw cancelled
                            } catch (_: Exception) {
                                false
                            } finally {
                                bytes.fill(0)
                            }
                        // A failed write leaves no empty or part-written new file behind (#2969); a file the user
                        // chose to replace stays.
                        if (!written) discardIf(uri) { wasEmpty }
                        written
                    }
                mutableState.update {
                    if (ok) {
                        it.copy(notice = notice(PgpNotice.Kind.Saved))
                    } else {
                        it.copy(error = PgpError(R.string.pgp_save_failed_title, R.string.pgp_save_failed))
                    }
                }
            }
        }

        /**
         * [PgpKeyFiles.discard] when [empty], to its end even when the screen is left meanwhile (#2969 review). Its
         * failure changes nothing the user sees: the error says the file wasn't saved.
         */
        private suspend fun discardIf(
            uri: Uri,
            empty: suspend () -> Boolean,
        ) {
            withContext(NonCancellable) {
                try {
                    if (empty()) files.discard(uri)
                } catch (_: Exception) {
                    // Left as it is.
                }
            }
        }

        // Delete and remove.

        fun askDelete(key: PgpKeyEntry) {
            val now = mutableState.value
            if (now.dialog != null || now.busy) return
            mutableState.update { it.copy(dialog = PgpDialog.Delete(key)) }
        }

        fun confirmDelete() {
            val dialog = mutableState.value.dialog as? PgpDialog.Delete ?: return
            start(
                Op(R.string.pgp_delete_failed_title, run = {
                    // False: it was already gone; the list is read again either way.
                    core.delete(dialog.key.fingerprint)
                    closeWith(PgpNotice.Kind.Deleted)
                }),
            )
        }

        fun askRemoveUnusable() {
            val now = mutableState.value
            if (now.dialog != null || now.busy || now.unusable <= 0) return
            mutableState.update { it.copy(dialog = PgpDialog.RemoveUnusable(now.unusable)) }
        }

        fun confirmRemoveUnusable() {
            if (mutableState.value.dialog !is PgpDialog.RemoveUnusable) return
            start(
                Op(R.string.pgp_remove_failed_title, run = {
                    val removed = core.removeUnusableSecretKeys()
                    closeWith(PgpNotice.Kind.RemovedUnusable, removed)
                }),
            )
        }

        /** Clears [peer]'s key-change mark, once the user has seen it. */
        fun acknowledge(peer: PgpPeerKey) {
            val accountId = mutableState.value.accountId ?: return
            val changedAt = peer.keyChangedAt ?: return
            start(
                Op(R.string.pgp_acknowledge_failed_title, run = {
                    val cleared = core.acknowledgePeerKeyChange(accountId, peer.addr, peer.fingerprint, changedAt)
                    val kind = if (cleared) PgpNotice.Kind.Acknowledged else PgpNotice.Kind.ChangedAgain
                    mutableState.update { it.copy(notice = notice(kind)) }
                    if (mutableState.value.accountId == accountId) loadPeers(accountId, after = null)
                }),
            )
        }

        /** The open dialog was cancelled: what it held goes. */
        fun cancelDialog() {
            if (mutableState.value.busy) return
            dropImport()
            mutableState.update { it.copy(dialog = null) }
            applyAccounts()
        }

        /** The device unlock closed: the waiting call runs again, or is dropped if it was cancelled. */
        fun authDone(ok: Boolean) {
            val op = waiting ?: return
            waiting = null
            mutableState.update { it.copy(auth = null) }
            if (ok) {
                op.retried = true
                viewModelScope.launch { execute(op) }
            } else {
                // The dialog stays, so the user can try again or cancel; the passphrase bytes go now.
                op.release()
                mutableState.update { it.copy(busy = false) }
            }
        }

        /** The phone has no screen lock to unlock with: the waiting call is dropped, and the screen says why. */
        fun authUnavailable() {
            if (waiting == null) return
            authDone(false)
            mutableState.update {
                it.copy(error = PgpError(R.string.pgp_unlock_title, R.string.pgp_unlock_unavailable))
            }
        }

        /**
         * The phone has no app to pick or save files ([saving] for the save picker): a waiting export is dropped and
         * zeroed, and the screen says why nothing opened.
         */
        fun noFileApp(saving: Boolean) {
            if (saving) saveTo(null)
            val title = if (saving) R.string.pgp_save_failed_title else R.string.pgp_import_failed_title
            mutableState.update { it.copy(error = PgpError(title, R.string.pgp_no_file_app)) }
        }

        fun errorShown() {
            mutableState.update { it.copy(error = null) }
        }

        fun noticeShown(shown: PgpNotice) {
            mutableState.update { if (it.notice == shown) it.copy(notice = null) else it }
        }

        override fun onCleared() {
            dropImport()
            dropSave()
            waiting?.release()
            waiting = null
        }

        private fun start(op: Op) {
            if (mutableState.value.busy) {
                op.release()
                return
            }
            mutableState.update { it.copy(busy = true) }
            viewModelScope.launch { execute(op) }
        }

        private suspend fun execute(op: Op) {
            try {
                op.run()
                op.release()
                mutableState.update { it.copy(busy = false) }
            } catch (_: PgpFailure.AuthenticationRequired) {
                if (op.retried) {
                    // Unlocked, yet the key still refuses: asking again would loop, so the call ends here.
                    op.release()
                    op.onFailure()
                    failed(op.title, pgpRetryRefusedText())
                } else {
                    // Kept, with its passphrase, until the unlock closes; busy stays on.
                    waiting = op
                    mutableState.update { it.copy(auth = PgpAuthRequest(++seq)) }
                }
            } catch (failure: PgpFailure) {
                op.release()
                op.onFailure()
                failed(op.title, pgpFailureText(failure))
            } catch (cancelled: CancellationException) {
                op.release()
                op.onFailure()
                throw cancelled
            } catch (_: Exception) {
                // A fault in the bindings (a panic comes as InternalException): its message is never shown.
                op.release()
                op.onFailure()
                failed(op.title, R.string.pgp_failure_internal)
            }
        }

        /** The call failed: its dialog closes and says why. */
        private fun failed(
            @StringRes title: Int,
            @StringRes text: Int,
        ) {
            mutableState.update { it.copy(busy = false, dialog = null, error = PgpError(title, text)) }
            mutableState.value.accountId?.let(::reload)
            applyAccounts()
        }

        private fun closeWith(
            kind: PgpNotice.Kind,
            count: Int = 0,
        ) {
            mutableState.update { it.copy(dialog = null, notice = notice(kind, count)) }
            mutableState.value.accountId?.let(::reload)
            applyAccounts()
        }

        /** An account change that came while a dialog was open, taken now that it has closed. */
        private fun applyAccounts() {
            if (mutableState.value.dialog == null) accounts?.let(::setAccounts)
        }

        private fun notice(
            kind: PgpNotice.Kind,
            count: Int = 0,
        ) = PgpNotice(kind, ++seq, count)

        private fun dropImport() {
            pendingImport?.fill(0)
            pendingImport = null
        }

        private fun dropSave() {
            pendingSave?.fill(0)
            pendingSave = null
        }
    }

/** The file name an export is offered under: the key id, never an address, and which part it holds. */
internal fun pgpFileName(
    key: PgpKeyEntry,
    secret: Boolean,
): String = "${key.keyId.filter(Char::isLetterOrDigit).uppercase()}-${if (secret) "secret" else "public"}.asc"

/**
 * What a call says when it still needs the unlock right after one succeeded. Below API 30 the prompt takes a weak
 * face or fingerprint, which never opens a screen-lock key, so it points at the PIN; from API 30 the prompt offers
 * only what opens the key, so the unlock just has to be done again.
 */
@StringRes
internal fun pgpRetryRefusedText(sdk: Int = Build.VERSION.SDK_INT): Int =
    if (sdk < Build.VERSION_CODES.R) {
        R.string.pgp_unlock_use_credential
    } else {
        R.string.pgp_failure_authentication_required
    }

/**
 * The sentence, with its next step, for each of the core's OpenPGP key failure codes (#529). No `else`: a new code
 * fails the build until it has its words.
 */
@StringRes
fun pgpFailureText(failure: PgpFailure): Int =
    when (failure) {
        is PgpFailure.NotFound -> R.string.pgp_failure_not_found
        is PgpFailure.UnknownAddress -> R.string.pgp_failure_unknown_address
        is PgpFailure.NoKeys -> R.string.pgp_failure_no_keys
        is PgpFailure.TooLarge -> R.string.pgp_failure_too_large
        is PgpFailure.TooManyKeys -> R.string.pgp_failure_too_many_keys
        is PgpFailure.Malformed -> R.string.pgp_failure_malformed
        is PgpFailure.PassphraseRequired -> R.string.pgp_failure_passphrase_required
        is PgpFailure.WrongPassphrase -> R.string.pgp_wrong_passphrase
        is PgpFailure.PassphraseEmpty -> R.string.pgp_failure_passphrase_empty
        is PgpFailure.PassphraseTooShort -> R.string.pgp_failure_passphrase_too_short
        is PgpFailure.PassphraseTooLong -> R.string.pgp_failure_passphrase_too_long
        is PgpFailure.NoSecret -> R.string.pgp_failure_no_secret
        is PgpFailure.StubbedSecret -> R.string.pgp_failure_stubbed_secret
        is PgpFailure.Unsupported -> R.string.pgp_failure_unsupported
        is PgpFailure.TooCostly -> R.string.pgp_failure_too_costly
        is PgpFailure.TooCostlyTogether -> R.string.pgp_failure_too_costly_together
        is PgpFailure.BadUserId -> R.string.pgp_failure_bad_user_id
        is PgpFailure.NotATestKey -> R.string.pgp_test_keys_only
        is PgpFailure.KeysUnavailable -> R.string.pgp_failure_keys_unavailable
        is PgpFailure.AuthenticationRequired -> R.string.pgp_failure_authentication_required
        is PgpFailure.SecretDamaged -> R.string.pgp_failure_secret_damaged
        is PgpFailure.KeyWrapNotInstalled -> R.string.pgp_failure_key_wrap_not_installed
        is PgpFailure.Platform -> R.string.pgp_failure_platform
        is PgpFailure.Storage -> R.string.pgp_failure_storage
        is PgpFailure.Internal -> R.string.pgp_failure_internal
    }
