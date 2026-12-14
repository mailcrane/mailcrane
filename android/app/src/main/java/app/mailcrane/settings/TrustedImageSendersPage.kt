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
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalAccessibilityManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.AccountSettingsCore
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.SenderTrustChanges
import app.mailcrane.core.TrustKind
import app.mailcrane.core.TrustedImageSender
import app.mailcrane.core.TrustedImagesFailure
import app.mailcrane.ui.components.AccountDot
import app.mailcrane.ui.components.MailcraneTopBar
import app.mailcrane.ui.components.UndoSnackbarHost
import app.mailcrane.ui.components.showUndo
import app.mailcrane.ui.components.undoTimeLeft
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import javax.inject.Inject

/** An account whose trusted senders the page lists (#2024): its section header shows its colour and address. */
data class TrustedImagesAccount(
    val id: Long,
    val email: String,
    val colorIndex: Int,
)

/** The page's account, from the app's account list. */
internal fun AccountSummary.trustedImagesAccount() = TrustedImagesAccount(id, email, color.toInt())

/** One account's trusted senders (#2024): its own list, as the core keeps one per account (ADR 0012). */
data class TrustedImagesSection(
    val account: TrustedImagesAccount,
    /** Domains first, then addresses, each A–Z ([trustedOrder]). */
    val senders: List<TrustedImageSender> = emptyList(),
    /** This account's list couldn't be read. */
    val unreadable: Boolean = false,
)

/**
 * A removed entry that Undo can still put back: the account it was removed from, the entry itself, and when it was
 * removed (`SystemClock.uptimeMillis`), as its Undo window runs from then (#656), not from each showing.
 */
data class RemovedSender(
    val accountId: Long,
    val sender: TrustedImageSender,
    val at: Long = 0,
)

data class TrustedImagesState(
    /** Every section was read at least once. */
    val loaded: Boolean = false,
    /** One per account, in the order the accounts were given. */
    val sections: List<TrustedImagesSection> = emptyList(),
    /** What the search field holds. */
    val query: String = "",
    /** The address or domain whose removal last failed, to say so. */
    val removeFailed: String? = null,
    /** The address or domain an Undo couldn't put back, to say so. */
    val undoFailed: String? = null,
    /** The last removal, while its snackbar can still undo it. */
    val undo: RemovedSender? = null,
) {
    /** How many entries the page holds, every account's together; null until the lists are read (#921). */
    val count: Int? get() = if (loaded) sections.sumOf { it.senders.size } else null

    /** Every list was read: the count is the whole count, not just the readable lists'. */
    val complete: Boolean get() = loaded && sections.none { it.unreadable }

    /** The search field shows past [SEARCH_FROM] entries, and stays while it holds text, whatever the count. */
    val showsSearch: Boolean get() = (count ?: 0) > SEARCH_FROM || query.isNotEmpty()

    /** [section]'s entries that match the search: the value holds what was typed, case aside. */
    fun shown(section: TrustedImagesSection): List<TrustedImageSender> {
        val q = query.trim()
        return if (q.isEmpty()) section.senders else section.senders.filter { it.value.contains(q, ignoreCase = true) }
    }
}

/** How many entries the page holds before it offers a search field (#2024). */
internal const val SEARCH_FROM = 10

/** Domains first, then addresses, each A–Z (#2024). */
internal val trustedOrder: Comparator<TrustedImageSender> =
    compareBy<TrustedImageSender> { if (it.kind == TrustKind.DOMAIN) 0 else 1 }.thenBy { it.value.lowercase() }

/**
 * The trusted image senders (#555) of one account (from its page) or of every account (from Privacy & security),
 * each account in its own section (#2024): whose pictures load without asking.
 */
@HiltViewModel
class TrustedImageSendersViewModel
    @Inject
    constructor(
        private val core: AccountSettingsCore,
        private val senderTrust: SenderTrustChanges,
    ) : ViewModel() {
        /** When a removal happens, for its Undo window; tests set their own. */
        internal var clock: () -> Long = SystemClock::uptimeMillis

        /**
         * Counts the page's openings (#2036 review): a removal or Undo still saving when the page closed (they run on
         * under NonCancellable) writes its Undo or failure only into the opening it started in, never into the next.
         */
        private var opening = 0

        private val _state = MutableStateFlow(TrustedImagesState())
        val state: StateFlow<TrustedImagesState> = _state.asStateFlow()

        /** Removals in flight, by account and entry: a second tap on the same entry does nothing (#555 self-review). */
        private val removing = mutableSetOf<Pair<Long, TrustedImageSender>>()

        /** The accounts listed, null until the page gives them. */
        private var accounts: List<TrustedImagesAccount>? = null

        /** The newest read; a newer one replaces it. */
        private var reading: Job? = null

        init {
            viewModelScope.launch {
                // A sender trusted or removed elsewhere (a message's banner, the other page): the lists are read
                // again, which also retries a failed read (#555 review).
                senderTrust.version.drop(1).collect { read() }
            }
        }

        /**
         * The accounts to list, as the app has them now. A removed account's section goes at once (the store
         * removes its entries with it), and so does an Undo offered for it.
         */
        fun setAccounts(list: List<TrustedImagesAccount>) {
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

        fun setQuery(query: String) = _state.update { it.copy(query = query) }

        /**
         * The page closed (#2024 self-review). An account's page shares this view model with its row, which outlives
         * the page: the next opening starts with no search typed, and a removal's Undo can't come back with it.
         */
        fun closed() {
            opening++
            _state.update { it.copy(query = "", undo = null, removeFailed = null, undoFailed = null) }
        }

        private fun read() {
            val list = accounts ?: return
            reading?.cancel()
            reading =
                viewModelScope.launch {
                    val sections =
                        list.map { account ->
                            try {
                                TrustedImagesSection(
                                    account,
                                    core.listTrustedImageSenders(account.id).sortedWith(trustedOrder),
                                )
                            } catch (_: TrustedImagesFailure) {
                                TrustedImagesSection(account, unreadable = true)
                            }
                        }
                    _state.update { it.copy(loaded = true, sections = sections) }
                }
        }

        /** Stops trusting [sender] for account [accountId]: its messages ask before loading pictures again. */
        fun remove(
            accountId: Long,
            sender: TrustedImageSender,
        ) {
            val key = accountId to sender
            if (!removing.add(key)) return
            _state.update { it.copy(removeFailed = null, undoFailed = null) }
            val startedIn = opening
            viewModelScope.launch {
                try {
                    // The removal and the trust refresh are one step, as for the server name (#492 review): an open
                    // message of this sender must stop loading its pictures at once, even if the page closes mid-save.
                    withContext(NonCancellable) {
                        core.untrustImageSender(accountId, sender.kind, sender.value)
                        senderTrust.changed()
                    }
                    _state.update { s ->
                        s.copy(
                            sections =
                                s.sections.map { section ->
                                    if (section.account.id == accountId) {
                                        section.copy(senders = section.senders.filterNot { it == sender })
                                    } else {
                                        section
                                    }
                                },
                            undo = if (opening == startedIn) RemovedSender(accountId, sender, clock()) else s.undo,
                        )
                    }
                } catch (_: TrustedImagesFailure) {
                    if (opening == startedIn) _state.update { it.copy(removeFailed = sender.value) }
                } finally {
                    removing.remove(key)
                }
            }
        }

        /**
         * Puts [entry] back (#2024): the same account, kind and value, with the core's `trust`. Only for the Undo on
         * offer, and once: a second Undo does nothing. If its account was removed meanwhile, nothing comes back and
         * nothing is said; any other failure says so, as the sender stays removed.
         */
        fun undo(entry: RemovedSender) {
            if (_state.value.undo != entry) return
            _state.update { it.copy(undo = null, undoFailed = null) }
            val startedIn = opening
            viewModelScope.launch {
                try {
                    // As for a removal: open messages of this sender load its pictures again straight away. The
                    // change also reads the lists again, which shows the entry back in its place.
                    withContext(NonCancellable) {
                        core.trustImageSender(entry.accountId, entry.sender.kind, entry.sender.value)
                        senderTrust.changed()
                    }
                } catch (_: TrustedImagesFailure) {
                    // An account that's gone took its entries with it: nothing to put back, nothing to say.
                    if (opening == startedIn && accounts.orEmpty().any { it.id == entry.accountId }) {
                        _state.update { it.copy(undoFailed = entry.sender.value) }
                    }
                }
            }
        }

        /** [entry]'s Undo is over (its snackbar timed out or was answered): it can't be undone any more. */
        fun undoOver(entry: RemovedSender) = _state.update { if (it.undo == entry) it.copy(undo = null) else it }
    }

/** The view model for the page and its row, by [key]: an account's page and its row share one. */
@Composable
internal fun trustedImagesViewModel(
    key: String,
    accounts: List<AccountSummary>,
): TrustedImageSendersViewModel {
    val viewModel = hiltViewModel<TrustedImageSendersViewModel>(key = key)
    val listed = remember(accounts) { accounts.map { it.trustedImagesAccount() } }
    LaunchedEffect(viewModel, listed) { viewModel.setAccounts(listed) }
    return viewModel
}

/**
 * The account page's row for the trusted senders (#2024): their count, which opens [account]'s page ([onOpen]).
 * The count shows nothing until the list is read (#921).
 */
@Composable
internal fun TrustedImagesRow(
    account: AccountSummary,
    onOpen: () -> Unit,
    viewModel: TrustedImageSendersViewModel = trustedImagesViewModel(trustedImagesKey(account.id), listOf(account)),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    TrustedImagesRowContent(state, onOpen)
}

/** The view model key of [accountId]'s trusted senders, on its page. */
internal fun trustedImagesKey(accountId: Long) = "trusted-images-$accountId"

/** The view model key, and the view model store's, of every account's trusted senders, from Privacy & security. */
internal const val TRUSTED_IMAGES_ALL = "trusted-images-all"

@Composable
internal fun TrustedImagesRowContent(
    state: TrustedImagesState,
    onOpen: () -> Unit,
) {
    val count = state.count
    OpeningRow(
        title = stringResource(R.string.settings_trusted_images_title),
        summary =
            when {
                count == null -> null
                count == 0 && state.sections.any { it.unreadable } ->
                    stringResource(R.string.settings_trusted_images_unreadable)
                count == 0 -> stringResource(R.string.settings_trusted_images_none)
                else -> pluralStringResource(R.plurals.settings_trusted_images_count, count, count)
            },
        onClick = onOpen,
        modifier = Modifier.testTag(TRUSTED_IMAGES_TAG),
    )
}

/**
 * The trusted senders' own page (#2024), for [accounts]: one account's from its page, every account's from Privacy &
 * security. [key] names its view model: an account's page shares its row's.
 */
@Composable
internal fun TrustedImageSendersPage(
    accounts: List<AccountSummary>,
    onBack: () -> Unit,
    key: String,
    viewModel: TrustedImageSendersViewModel = trustedImagesViewModel(key, accounts),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val leave = {
        viewModel.closed()
        onBack()
    }
    // Before the screen's own Back, which doesn't know to clear the page's search and Undo.
    BackHandler(onBack = leave)
    TrustedImageSendersContent(
        state = state,
        onBack = leave,
        onQuery = viewModel::setQuery,
        onRemove = viewModel::remove,
        onUndo = viewModel::undo,
        onUndoOver = viewModel::undoOver,
    )
}

/** How long a removal's Undo stays, before the time accessibility settings ask for. */
private const val UNDO_MILLIS = 10_000L

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun TrustedImageSendersContent(
    state: TrustedImagesState,
    onBack: () -> Unit,
    onQuery: (String) -> Unit,
    onRemove: (Long, TrustedImageSender) -> Unit,
    onUndo: (RemovedSender) -> Unit,
    onUndoOver: (RemovedSender) -> Unit,
) {
    val snackbar = remember { SnackbarHostState() }
    val removedText = state.undo?.let { stringResource(R.string.settings_trusted_images_removed, it.sender.value) }
    val undoLabel = stringResource(R.string.settings_trusted_images_undo)
    // Longer when the user's accessibility settings ask for it, so TalkBack users can reach Undo.
    val a11y = LocalAccessibilityManager.current
    val undoMillis =
        a11y?.calculateRecommendedTimeoutMillis(UNDO_MILLIS, containsText = true, containsControls = true)
            ?: UNDO_MILLIS
    LaunchedEffect(state.undo) {
        val offer = state.undo ?: return@LaunchedEffect
        // A newer removal, or the Undo itself, changes the offer: this snackbar then goes.
        // What's left of its window since the removal: a rotation doesn't start it again (#656).
        val left = undoTimeLeft(offer.at, SystemClock.uptimeMillis(), undoMillis)
        if (snackbar.showUndo(removedText.orEmpty(), undoLabel, left, offer)) onUndo(offer)
        onUndoOver(offer)
    }
    val count = state.count
    val failed =
        state.removeFailed?.let { stringResource(R.string.settings_trusted_images_remove_failed, it) }
            ?: state.undoFailed?.let { stringResource(R.string.settings_trusted_images_undo_failed, it) }
    Scaffold(
        snackbarHost = {
            // The tap counts at the click, even if a rotation cancels the snackbar's coroutine in the same frame.
            UndoSnackbarHost(snackbar, onTapped = { (it as? RemovedSender)?.let(onUndo) })
        },
        topBar = {
            MailcraneTopBar(
                title = stringResource(R.string.settings_trusted_images_title),
                // The count, read with the title as the screen's heading (TalkBack).
                // None while a list couldn't be read: the count would leave its senders out.
                subtitle =
                    count?.takeIf { state.complete }?.let {
                        {
                            Text(
                                if (it == 0) {
                                    stringResource(R.string.settings_trusted_images_none)
                                } else {
                                    pluralStringResource(R.plurals.settings_trusted_images_count, it, it)
                                },
                                style = MaterialTheme.typography.bodyMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    },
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
            // Shrinks for the keyboard, so the search field stays above it (#2357).
            Modifier
                .fillMaxSize()
                .padding(padding)
                .consumeWindowInsets(padding)
                .imePadding()
                .testTag(TRUSTED_IMAGES_PAGE_TAG),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            item(key = "explain") {
                Column(Modifier.column(), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Explain(stringResource(R.string.settings_trusted_images_explain))
                    Explain(stringResource(R.string.settings_trusted_images_per_account))
                }
            }
            if (state.showsSearch) {
                item(key = "search") {
                    OutlinedTextField(
                        value = state.query,
                        onValueChange = onQuery,
                        label = { Text(stringResource(R.string.settings_trusted_images_search)) },
                        singleLine = true,
                        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                        modifier =
                            Modifier
                                .column()
                                .padding(horizontal = 16.dp, vertical = 8.dp)
                                .testTag(TRUSTED_IMAGES_SEARCH_TAG),
                    )
                }
            }
            if (state.loaded) senders(state, onRemove)
            failed?.let {
                item(key = "failed") {
                    Text(
                        text = it,
                        color = MaterialTheme.colorScheme.error,
                        modifier =
                            Modifier
                                .column()
                                .padding(horizontal = 16.dp, vertical = 8.dp)
                                .semantics { liveRegion = LiveRegionMode.Polite },
                    )
                }
            }
        }
    }
}

/** The page's sections, one per account, each with a header when there are several. */
private fun LazyListScope.senders(
    state: TrustedImagesState,
    onRemove: (Long, TrustedImageSender) -> Unit,
) {
    // Nothing trusted anywhere: one empty state, not one per account.
    if (state.sections.none { it.unreadable || it.senders.isNotEmpty() }) {
        item(key = "empty") { Note(stringResource(R.string.settings_trusted_images_empty)) }
        return
    }
    val searching = state.query.isNotBlank()
    val headers = state.sections.size > 1
    var matches = 0
    for (section in state.sections) {
        val shown = state.shown(section)
        matches += shown.size
        // While searching, only the accounts with a match, and those whose list couldn't be read (#2024 self-review).
        if (searching && shown.isEmpty() && !section.unreadable) continue
        val id = section.account.id
        if (headers) item(key = "header-$id") { SectionHeader(section.account) }
        when {
            section.unreadable ->
                item(
                    key = "unreadable-$id",
                ) { Note(stringResource(R.string.settings_trusted_images_unreadable), error = true) }
            shown.isEmpty() -> item(key = "none-$id") { Note(stringResource(R.string.settings_trusted_images_none)) }
            else ->
                items(shown, key = { "sender-$id-${it.kind}-${it.value}" }) { sender ->
                    SenderRow(sender, onRemove = { onRemove(id, sender) })
                }
        }
    }
    if (searching && matches == 0 && state.sections.none { it.unreadable }) {
        item(key = "no-match") { Note(stringResource(R.string.settings_trusted_images_no_match, state.query.trim())) }
    }
}

/** A row of the page: the settings column's width at most, centred (#1283). */
private fun Modifier.column() = widthIn(max = SETTINGS_MAX_WIDTH).fillMaxWidth()

@Composable
private fun Explain(text: String) {
    Text(
        text = text,
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp),
    )
}

/** An account's section header: its colour and address, a heading for TalkBack. */
@Composable
private fun SectionHeader(account: TrustedImagesAccount) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier =
            Modifier
                .column()
                .padding(start = 16.dp, end = 16.dp, top = 24.dp, bottom = 8.dp)
                .semantics(mergeDescendants = true) { heading() }
                .testTag("$TRUSTED_IMAGES_TAG-account-${account.id}"),
    ) {
        AccountDot(account.colorIndex)
        Text(account.email, style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary)
    }
}

@Composable
private fun Note(
    text: String,
    error: Boolean = false,
) {
    Text(
        text = text,
        style = MaterialTheme.typography.bodyMedium,
        color = if (error) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.column().padding(horizontal = 16.dp, vertical = 8.dp),
    )
}

@Composable
private fun SenderRow(
    sender: TrustedImageSender,
    onRemove: () -> Unit,
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        // The text takes what the button leaves, so a long address wraps and the button stays on screen at 200 %.
        modifier = Modifier.column().heightIn(min = 56.dp).padding(start = 16.dp, end = 4.dp),
    ) {
        Column(Modifier.weight(1f).padding(vertical = 8.dp)) {
            Text(sender.value, style = MaterialTheme.typography.bodyLarge)
            Text(
                text =
                    when (sender.kind) {
                        TrustKind.ADDRESS -> stringResource(R.string.settings_trusted_images_address)
                        TrustKind.DOMAIN -> stringResource(R.string.settings_trusted_images_domain_only, sender.value)
                    },
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        IconButton(onClick = onRemove) {
            Icon(
                painterResource(R.drawable.ic_mc_close),
                contentDescription = stringResource(R.string.settings_trusted_images_remove, sender.value),
            )
        }
    }
}

/** The account page row's test tag (#555, a row since #2024) and its registry key. */
internal const val TRUSTED_IMAGES_TAG = "trusted-images"
internal const val TRUSTED_IMAGES_KEY = "trusted_images"

/** The page's list and its search field (#2024). */
internal const val TRUSTED_IMAGES_PAGE_TAG = "trusted-images-page"
internal const val TRUSTED_IMAGES_SEARCH_TAG = "trusted-images-search"
