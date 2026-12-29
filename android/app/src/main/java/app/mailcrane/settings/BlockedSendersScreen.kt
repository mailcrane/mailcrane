package app.mailcrane.settings

import android.os.SystemClock
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalAccessibilityManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.AccountSettingsCore
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.BlockFailure
import app.mailcrane.core.BlockedSenderInfo
import app.mailcrane.core.BlockedSenderKind
import app.mailcrane.core.MailboxCore
import app.mailcrane.ui.components.AccountDot
import app.mailcrane.ui.components.MailcraneTopBar
import app.mailcrane.ui.components.UndoSnackbarHost
import app.mailcrane.ui.components.showUndo
import app.mailcrane.ui.components.undoTimeLeft
import app.mailcrane.ui.messagelist.spokenAddress
import app.mailcrane.ui.text.ltrIsolate
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import javax.inject.Inject

/** An account whose blocked senders the page lists (#3025): its section header shows its colour and address. */
data class BlockedSendersAccount(
    val id: Long,
    val email: String,
    val colorIndex: Int,
)

/** One account's blocked senders: its own list, as the core keeps one per account. */
data class BlockedSendersSection(
    val account: BlockedSendersAccount,
    /** Newest first. */
    val entries: List<BlockedSenderInfo> = emptyList(),
    /** This account's list couldn't be read. */
    val unreadable: Boolean = false,
)

/**
 * An unblocked entry that Undo can still block again: its account, the entry as it was, and when it was unblocked
 * (`SystemClock.uptimeMillis`), as its Undo window runs from then (#656).
 */
data class UnblockedSender(
    val accountId: Long,
    val entry: BlockedSenderInfo,
    val at: Long = 0,
)

data class BlockedSendersState(
    /** Every section was read at least once. */
    val loaded: Boolean = false,
    /** One per account, in the order the accounts were given. */
    val sections: List<BlockedSendersSection> = emptyList(),
    /** The entry whose Unblock last failed, as shown, to say so. */
    val unblockFailed: String? = null,
    /** The entry an Undo couldn't block again, as shown, to say so. */
    val undoFailed: String? = null,
    /** The last Unblock, while its snackbar can still undo it. */
    val undo: UnblockedSender? = null,
)

/** The blocked senders of every account (#3025), each account in its own section, with Unblock and its Undo. */
@HiltViewModel
class BlockedSendersViewModel
    @Inject
    constructor(
        private val core: AccountSettingsCore,
        private val mailbox: MailboxCore,
    ) : ViewModel() {
        /** When an Unblock happens, for its Undo window; tests set their own. */
        internal var clock: () -> Long = SystemClock::uptimeMillis

        private val _state = MutableStateFlow(BlockedSendersState())
        val state: StateFlow<BlockedSendersState> = _state.asStateFlow()

        /** Unblocks in flight, by account and entry: a second tap on the same entry does nothing. */
        private val unblocking = mutableSetOf<Pair<Long, BlockedSenderInfo>>()

        /** The accounts listed, null until the page gives them. */
        private var accounts: List<BlockedSendersAccount>? = null

        /** The newest read; a newer one replaces it. */
        private var reading: Job? = null

        /** The accounts to list, as the app has them now. A removed account's section, and its Undo, go at once. */
        fun setAccounts(list: List<BlockedSendersAccount>) {
            if (list == accounts) return
            accounts = list
            val ids = list.map { it.id }.toSet()
            _state.update { s ->
                s.copy(
                    sections = s.sections.filter { it.account.id in ids },
                    undo = s.undo?.takeIf { it.accountId in ids },
                )
            }
            read()
        }

        private fun read() {
            val list = accounts ?: return
            reading?.cancel()
            reading =
                viewModelScope.launch {
                    val sections =
                        list.map { account ->
                            try {
                                // The core lists them oldest first.
                                BlockedSendersSection(account, core.listBlockedSenders(account.id).reversed())
                            } catch (_: BlockFailure) {
                                BlockedSendersSection(account, unreadable = true)
                            }
                        }
                    _state.update { it.copy(loaded = true, sections = sections) }
                }
        }

        /** Stops blocking [entry] for account [accountId]; mail already in Trash stays there. */
        fun unblock(
            accountId: Long,
            entry: BlockedSenderInfo,
        ) {
            val key = accountId to entry
            if (!unblocking.add(key)) return
            _state.update { it.copy(unblockFailed = null, undoFailed = null) }
            viewModelScope.launch {
                try {
                    withContext(NonCancellable) { core.unblockSender(accountId, entry.kind, entry.value) }
                    _state.update { it.copy(undo = UnblockedSender(accountId, entry, clock())) }
                    // Read rather than edited, so a read already under way can't bring the entry back.
                    read()
                } catch (_: BlockFailure) {
                    _state.update { it.copy(unblockFailed = entry.display) }
                } finally {
                    unblocking.remove(key)
                }
            }
        }

        /**
         * Blocks [unblocked] again; it is now the list's newest. Only for the Undo on offer, and once. If its account
         * was removed meanwhile nothing is said: its list went with it.
         */
        fun undo(unblocked: UnblockedSender) {
            if (_state.value.undo != unblocked) return
            _state.update { it.copy(undo = null, undoFailed = null) }
            viewModelScope.launch {
                try {
                    withContext(NonCancellable) { mailbox.blockAgain(unblocked.accountId, unblocked.entry) }
                    read()
                } catch (_: BlockFailure) {
                    if (accounts.orEmpty().any { it.id == unblocked.accountId }) {
                        _state.update { it.copy(undoFailed = unblocked.entry.display) }
                    }
                }
            }
        }

        /** [unblocked]'s Undo is over (its snackbar timed out or was answered): it can't be undone any more. */
        fun undoOver(unblocked: UnblockedSender) =
            _state.update { if (it.undo == unblocked) it.copy(undo = null) else it }
    }

/** The blocked senders' page (#3025), for every account in [accounts], opened from Privacy & security. */
@Composable
internal fun BlockedSendersPage(
    accounts: List<AccountSummary>,
    onBack: () -> Unit,
    viewModel: BlockedSendersViewModel = hiltViewModel(),
) {
    val listed =
        remember(accounts) { accounts.map { BlockedSendersAccount(it.id, it.email, it.color.toInt()) } }
    LaunchedEffect(viewModel, listed) { viewModel.setAccounts(listed) }
    val state by viewModel.state.collectAsStateWithLifecycle()
    BackHandler(onBack = onBack)
    BlockedSendersContent(
        state = state,
        onBack = onBack,
        onUnblock = viewModel::unblock,
        onUndo = viewModel::undo,
        onUndoOver = viewModel::undoOver,
    )
}

/** How long an Unblock's Undo stays, before the time accessibility settings ask for. */
private const val UNDO_MILLIS = 10_000L

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun BlockedSendersContent(
    state: BlockedSendersState,
    onBack: () -> Unit,
    onUnblock: (Long, BlockedSenderInfo) -> Unit,
    onUndo: (UnblockedSender) -> Unit,
    onUndoOver: (UnblockedSender) -> Unit,
) {
    val snackbar = remember { SnackbarHostState() }
    val unblockedText =
        state.undo?.let { stringResource(R.string.settings_blocked_senders_unblocked, ltrIsolate(it.entry.display)) }
    val undoLabel = stringResource(R.string.undo_send_undo)
    // Longer when the user's accessibility settings ask for it, so TalkBack users can reach Undo.
    val a11y = LocalAccessibilityManager.current
    val undoMillis =
        a11y?.calculateRecommendedTimeoutMillis(UNDO_MILLIS, containsText = true, containsControls = true)
            ?: UNDO_MILLIS
    LaunchedEffect(state.undo) {
        val offer = state.undo ?: return@LaunchedEffect
        // What's left of its window since the Unblock: a rotation doesn't start it again (#656).
        val left = undoTimeLeft(offer.at, SystemClock.uptimeMillis(), undoMillis)
        if (snackbar.showUndo(unblockedText.orEmpty(), undoLabel, left, offer)) onUndo(offer)
        onUndoOver(offer)
    }
    val failed =
        state.unblockFailed?.let { stringResource(R.string.settings_blocked_senders_unblock_failed, ltrIsolate(it)) }
            ?: state.undoFailed?.let { stringResource(R.string.settings_blocked_senders_undo_failed, ltrIsolate(it)) }
    Scaffold(
        snackbarHost = {
            // The tap counts at the click, even if a rotation cancels the snackbar's coroutine in the same frame.
            UndoSnackbarHost(snackbar, onTapped = { (it as? UnblockedSender)?.let(onUndo) })
        },
        topBar = {
            MailcraneTopBar(
                title = stringResource(R.string.settings_blocked_senders_title),
                navigationIcon = {
                    IconButton(onClick = onBack) {
                        Icon(
                            painter = painterResource(R.drawable.ic_mc_back),
                            contentDescription = stringResource(R.string.settings_back),
                        )
                    }
                },
            )
        },
    ) { padding ->
        // As wide as the other settings screens, centred on a wide screen (#1283).
        LazyColumn(
            Modifier
                .fillMaxSize()
                .padding(padding)
                .consumeWindowInsets(padding)
                .testTag(BLOCKED_SENDERS_PAGE),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            // The explanation is the empty state too: on its own when nobody is blocked.
            item(key = "explain") { Note(stringResource(R.string.settings_blocked_senders_explain)) }
            failed?.let {
                item(key = "failed") {
                    Note(it, error = true, modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
                }
            }
            if (state.loaded) blockedSections(state.sections, onUnblock)
        }
    }
}

/** One section per account, each with a header when there are several; none when nobody is blocked anywhere. */
private fun LazyListScope.blockedSections(
    sections: List<BlockedSendersSection>,
    onUnblock: (Long, BlockedSenderInfo) -> Unit,
) {
    if (sections.none { it.unreadable || it.entries.isNotEmpty() }) return
    for (section in sections) {
        val id = section.account.id
        if (sections.size > 1) item(key = "header-$id") { SectionHeader(section.account) }
        when {
            section.unreadable ->
                item(key = "unreadable-$id") {
                    Note(stringResource(R.string.settings_blocked_senders_unreadable), error = true)
                }
            section.entries.isEmpty() ->
                item(key = "none-$id") { Note(stringResource(R.string.settings_blocked_senders_none)) }
            else ->
                items(section.entries, key = { "blocked-$id-${it.kind}-${it.value}" }) { entry ->
                    BlockedSenderRow(entry, onUnblock = { onUnblock(id, entry) })
                }
        }
    }
}

/** A row of the page: the settings column's width at most, centred (#1283). */
private fun Modifier.column() = widthIn(max = SETTINGS_MAX_WIDTH).fillMaxWidth()

/** An account's section header: its colour and address, a heading for TalkBack. */
@Composable
private fun SectionHeader(account: BlockedSendersAccount) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier =
            Modifier
                .column()
                .padding(start = 16.dp, end = 16.dp, top = 24.dp, bottom = 8.dp)
                .semantics(mergeDescendants = true) { heading() }
                .testTag("blocked-senders-account-${account.id}"),
    ) {
        AccountDot(account.colorIndex)
        Text(account.email, style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary)
    }
}

@Composable
private fun Note(
    text: String,
    modifier: Modifier = Modifier,
    error: Boolean = false,
) {
    Text(
        text = text,
        style = MaterialTheme.typography.bodyMedium,
        color = if (error) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = modifier.column().padding(horizontal = 16.dp, vertical = 8.dp),
    )
}

@Composable
private fun BlockedSenderRow(
    entry: BlockedSenderInfo,
    onUnblock: () -> Unit,
) {
    // An international domain is shown in its own letters; TalkBack adds the form mail carries (#3025).
    val spoken = spokenAddress(entry.display, entry.value)
    val unblock = stringResource(R.string.settings_blocked_senders_unblock_one, spoken ?: entry.display)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        // The text takes what the button leaves, so a long address wraps and the button stays on screen at 200 %.
        modifier = Modifier.column().heightIn(min = 56.dp).padding(start = 16.dp, end = 4.dp),
    ) {
        Column(Modifier.weight(1f).padding(vertical = 8.dp)) {
            Text(
                ltrIsolate(entry.display),
                style = MaterialTheme.typography.bodyLarge,
                modifier = if (spoken == null) Modifier else Modifier.semantics { contentDescription = spoken },
            )
            Text(
                text =
                    stringResource(
                        when (entry.kind) {
                            BlockedSenderKind.ADDRESS -> R.string.settings_blocked_senders_address
                            BlockedSenderKind.DOMAIN -> R.string.settings_blocked_senders_domain
                        },
                    ),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        TextButton(onClick = onUnblock, modifier = Modifier.semantics { contentDescription = unblock }) {
            Text(stringResource(R.string.settings_blocked_senders_unblock))
        }
    }
}

/** The page's list, and the view model store's key for it. */
internal const val BLOCKED_SENDERS_PAGE = "blocked-senders-page"
