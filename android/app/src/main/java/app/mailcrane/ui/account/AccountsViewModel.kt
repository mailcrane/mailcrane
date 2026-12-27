package app.mailcrane.ui.account

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.StartLog
import app.mailcrane.core.AccountRemoval
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.AccountsChanged
import app.mailcrane.core.MailcraneCore
import app.mailcrane.core.RemoveAccountFailure
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.UNIFIED_FOLDER_ID
import app.mailcrane.notify.AccountChannels
import app.mailcrane.settings.AppSettings
import app.mailcrane.settings.StartView
import app.mailcrane.widget.WidgetRefresh
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import javax.inject.Inject

data class AccountsState(
    /** Null until the saved accounts are read. */
    val accounts: List<AccountSummary>? = null,
    /**
     * The saved accounts couldn't be read at start (#792). The app shows that, with Try again, never the
     * first-run screen, which would look like every account was gone.
     */
    val loadFailed: Boolean = false,
    /** The account shown; null when there are none. */
    val currentId: Long? = null,
    /** Removing an account failed. */
    val removeFailed: Boolean = false,
    /** Open the Unified Inbox first (M4-16); cleared by [AccountsViewModel.startShown]. */
    val startInUnified: Boolean = false,
    /** Open this folder of the account first ("Last used", #373); cleared by [AccountsViewModel.startShown]. */
    val startFolderId: Long? = null,
)

/** Where the app opens (M4-16): an account, whether in the Unified Inbox, and whether the setting must reset. */
data class StartChoice(
    val accountId: Long?,
    val unified: Boolean,
    /** The chosen account is gone: the setting goes back to "Last used". */
    val resetToLast: Boolean = false,
    /**
     * The folder of [accountId] to open ("Last used", #373). The folder list opens its inbox instead when the
     * account no longer has it.
     */
    val folderId: Long? = null,
)

/** Picks the start view from "Open the app on", the accounts [ids], and what was shown last. */
fun startChoice(
    view: StartView,
    ids: List<Long>,
    lastAccountId: Long,
    lastFolderId: Long,
): StartChoice {
    val last = lastAccountId.takeIf { it in ids } ?: ids.firstOrNull()
    // The Unified Inbox is only offered with two or more accounts (#373 review).
    val several = ids.size > 1
    return when (view) {
        StartView.Unified ->
            if (several) StartChoice(last, unified = true) else StartChoice(last, unified = false, resetToLast = true)
        // The folder shown last, kept in settings, so it survives a reboot or the app being swiped away
        // (#373, lead's decision). The account shown last is gone: All inboxes, or the only account left.
        StartView.Last ->
            when {
                lastAccountId !in ids -> StartChoice(last, unified = several && lastAccountId != 0L)
                lastFolderId == UNIFIED_FOLDER_ID -> StartChoice(last, unified = several)
                else -> StartChoice(last, unified = false, folderId = lastFolderId.takeIf { it > 0 })
            }
        is StartView.Account ->
            if (view.accountId in ids) {
                StartChoice(view.accountId, unified = false)
            } else {
                StartChoice(ids.firstOrNull(), unified = false, resetToLast = true)
            }
    }
}

/**
 * The saved accounts and which one is shown (M4-01). Opens where "Open the app on" says (M4-16): by default
 * the account and inbox shown last.
 */
@HiltViewModel
class AccountsViewModel
    @Inject
    constructor(
        private val core: MailcraneCore,
        private val settings: AppSettings,
        // Removes through the engine that runs live updates, so they stop with the account (#1452).
        private val removal: AccountRemoval,
        // Live updates start for an account added, and stop for one removed, without a relaunch (#1422).
        private val accountsChanged: AccountsChanged,
        // A removed account's notifications and channel go with it (#1324, #1439)...
        private val channels: AccountChannels,
        // ...and so do its rows in the home-screen widget (#1324).
        private val widgets: WidgetRefresh,
    ) : ViewModel() {
        private val _state = MutableStateFlow(AccountsState())
        val state: StateFlow<AccountsState> = _state.asStateFlow()

        private var starting: Job? = null

        // An account added while its list couldn't be read (#838): the next start opens it, not the last one.
        private var pendingAdded: Long? = null

        init {
            viewModelScope.launch { start() }
        }

        /** The start screen's Try again after the accounts couldn't be read (#792). */
        fun retryStart() {
            // A second tap while a try is running does nothing (#808 review).
            if (starting?.isActive == true) return
            _state.update { it.copy(loadFailed = false) }
            starting = viewModelScope.launch { start() }
        }

        private suspend fun start() {
            run {
                val accounts =
                    try {
                        core.listAccounts()
                    } catch (_: SyncFailure) {
                        _state.update { it.copy(loadFailed = true) }
                        return
                    }
                val view = settings.startView.first()
                val choice =
                    startChoice(
                        view,
                        accounts.map { it.id },
                        settings.lastAccountId.first(),
                        settings.lastFolderId.first(),
                    )
                StartLog.choice(
                    StartView.encode(view).substringBefore(':'),
                    choice.accountId != null,
                    choice.unified,
                    choice.folderId,
                )
                if (choice.resetToLast) settings.setStartView(StartView.Last)
                val added = pendingAdded?.takeIf { id -> accounts.any { it.id == id } }
                pendingAdded = null
                if (added != null) {
                    reload(preferred = added, listed = accounts)
                    // Its live updates, which the failed read held back (#1422).
                    accountsChanged.accountsChanged()
                    return
                }
                // In the same state update as the account, so no frame shows the inbox first (#373 review).
                reload(
                    preferred = choice.accountId,
                    listed = accounts,
                    startInUnified = choice.unified,
                    startFolderId = choice.folderId,
                )
            }
        }

        private suspend fun reload(
            preferred: Long?,
            listed: List<AccountSummary>? = null,
            startInUnified: Boolean? = null,
            startFolderId: Long? = null,
        ) {
            // A failed re-read keeps the accounts shown (#792); the next change reads again.
            val accounts =
                listed ?: try {
                    core.listAccounts()
                } catch (_: SyncFailure) {
                    return
                }
            val current =
                accounts.firstOrNull { it.id == preferred }?.id
                    ?: accounts.firstOrNull { it.id == _state.value.currentId }?.id
                    ?: accounts.firstOrNull()?.id
            _state.update {
                it.copy(
                    accounts = accounts,
                    currentId = current,
                    startInUnified = startInUnified ?: it.startInUnified,
                    startFolderId = startFolderId ?: it.startFolderId,
                )
            }
            current?.let { settings.setLastAccountId(it) }
        }

        /** Shows account [id]. */
        fun select(id: Long) {
            if (_state.value.accounts?.any { it.id == id } != true) return
            // The start folder belongs to the account opened first; another one opens its inbox.
            _state.update { it.copy(currentId = id, startFolderId = null) }
            viewModelScope.launch { settings.setLastAccountId(id) }
        }

        /**
         * Shows folder [folderId] of account [accountId] (#1856): "Go to" on a message of another account that was
         * moved. The account is selected as [select] does, and the folder is opened once as a start folder is; if the
         * account no longer has it, its inbox opens. An unknown account changes nothing: never the current account's
         * folder by that number.
         */
        fun openFolder(
            accountId: Long,
            folderId: Long,
        ) {
            if (_state.value.accounts?.any { it.id == accountId } != true) return
            _state.update { it.copy(currentId = accountId, startFolderId = folderId, startInUnified = false) }
            viewModelScope.launch { settings.setLastAccountId(accountId) }
        }

        /** The start view was shown: switching accounts later opens their inbox as usual. */
        fun startShown() {
            _state.update { it.copy(startInUnified = false, startFolderId = null) }
        }

        /** Folder [id] is shown ([UNIFIED_FOLDER_ID] for the Unified Inbox), for "Last used" (M4-16). */
        fun folderShown(id: Long) {
            viewModelScope.launch { settings.setLastFolderId(id) }
        }

        /** Something about the accounts changed, such as a colour (M4-20): load them again. */
        fun refresh() {
            viewModelScope.launch { reload(preferred = _state.value.currentId) }
            accountsChanged.accountsChanged()
        }

        /**
         * A new account was saved: show it. A failed re-read is tried once more, then the start-failure state
         * shows (Try again), never the welcome screen or the old accounts as if nothing was saved (#838).
         */
        fun added(id: Long) {
            viewModelScope.launch {
                val accounts =
                    try {
                        core.listAccounts()
                    } catch (_: SyncFailure) {
                        try {
                            core.listAccounts()
                        } catch (_: SyncFailure) {
                            pendingAdded = id
                            _state.update { it.copy(accounts = null, currentId = null, loadFailed = true) }
                            return@launch
                        }
                    }
                reload(preferred = id, listed = accounts)
                accountsChanged.accountsChanged()
            }
        }

        /**
         * Removes account [id] (the screen has asked first) and shows another one, if any. Once it's removed and
         * shown gone, the notifications and channel of every account not in the re-read list go, and the widget
         * redraws (#1324, #1439): the whole list, so a new-mail post for [id] made before the re-read is caught
         * too. One made after the prune stays until the next start's sweep. A failed removal or re-read takes
         * nothing away.
         */
        fun remove(id: Long) {
            viewModelScope.launch {
                val removed =
                    try {
                        removal.remove(id)
                        accountsChanged.accountsChanged()
                        _state.update { it.copy(removeFailed = false) }
                        // The account the app opened on is gone, or the Unified Inbox no longer is offered
                        // (fewer than two accounts left): "Last used" from now on.
                        val left = _state.value.accounts?.count { it.id != id } ?: 0
                        val view = settings.startView.first()
                        if (view == StartView.Account(id) || (view == StartView.Unified && left < 2)) {
                            settings.setStartView(StartView.Last)
                        }
                        true
                    } catch (_: RemoveAccountFailure) {
                        _state.update { it.copy(removeFailed = true) }
                        false
                    }
                val listed =
                    try {
                        core.listAccounts()
                    } catch (_: SyncFailure) {
                        null
                    }
                // A failed re-read keeps the accounts shown, less the one just removed (#808 review); one whose
                // removal failed stays.
                val kept = _state.value.accounts?.filterNot { removed && it.id == id }
                val shown = listed ?: kept ?: return@launch
                // Shown gone first, so a notification tap for it meanwhile gets the "removed" toast (#1594 review).
                reload(preferred = _state.value.currentId?.takeIf { it != id }, listed = shown)
                if (removed && listed != null) {
                    channels.prune(listed.map { it.id }.toSet())
                    widgets.refresh()
                }
            }
        }
    }
