package app.mailcrane.ui.search

import android.os.SystemClock
import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DatePickerDialog
import androidx.compose.material3.DateRangePicker
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.ListItem
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.material3.rememberDateRangePickerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.ActionFailure
import app.mailcrane.core.ColourFlag
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.DraftSearchResult
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.NO_FILTERS
import app.mailcrane.core.SearchFilters
import app.mailcrane.core.SearchFlag
import app.mailcrane.core.SearchInbox
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.UNIFIED_FOLDER_ID
import app.mailcrane.settings.AppSettings
import app.mailcrane.ui.components.AccountDot
import app.mailcrane.ui.components.CollectPending
import app.mailcrane.ui.components.ColourFlagDots
import app.mailcrane.ui.components.MailcraneTopBar
import app.mailcrane.ui.components.NoResultsState
import app.mailcrane.ui.components.PendingEvents
import app.mailcrane.ui.components.UndoClock
import app.mailcrane.ui.components.UndoSnackbarHost
import app.mailcrane.ui.components.colourFlagName
import app.mailcrane.ui.components.colourFlagNames
import app.mailcrane.ui.components.dismissShownUndo
import app.mailcrane.ui.components.followUndoOffers
import app.mailcrane.ui.components.tapThroughFling
import app.mailcrane.ui.compose.DraftRow
import app.mailcrane.ui.folders.AddressText
import app.mailcrane.ui.messagelist.HandedNotice
import app.mailcrane.ui.messagelist.HandedUndo
import app.mailcrane.ui.messagelist.HandedUndoOffers
import app.mailcrane.ui.messagelist.ListUndoOffer
import app.mailcrane.ui.messagelist.MessageRow
import app.mailcrane.ui.messagelist.UndoHandOff
import app.mailcrane.ui.messagelist.UndoOffer
import app.mailcrane.ui.messagelist.accountLabels
import app.mailcrane.ui.messagelist.showListUndo
import app.mailcrane.ui.messagelist.takesHandedFor
import app.mailcrane.ui.messagelist.undoBlocked
import app.mailcrane.ui.text.isolate
import app.mailcrane.ui.text.ltrDirection
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import java.time.LocalDate
import java.time.ZonedDateTime
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle

data class SearchState(
    val query: String = "",
    /** Null before the first search of the current query finishes. */
    val results: List<MessageSummary>? = null,
    /** The server is being asked for matches that were never downloaded. */
    val searchingServer: Boolean = false,
    /** The filters the query uses, shown as chips (M4-21). */
    val filters: SearchFilters = NO_FILTERS,
    /**
     * The last search of this device's mail failed (#792): said with Try again, never shown as "no results".
     * The results found before stay.
     */
    val failed: Boolean = false,
    /** The query [results] were found for (#808 review). */
    val resultsQuery: String? = null,
    /**
     * The server was asked about this [query] and answered (#1339); a new query starts without it. False when the
     * server wasn't asked: a query with nothing it can search, or one whose `in:` or `account:` leaves the folder out
     * (#1339 review).
     */
    val serverSearched: Boolean = false,
    /**
     * The server's answer for this [query] covers only the folder's newer messages (#2699): its search stopped at a cap
     * on round trips, or at a part the server didn't answer. Its matches are real, but "no matches on the server" would
     * be untrue, so the screen says older messages weren't searched (P1, P8). A new query starts without it.
     */
    val serverIncomplete: Boolean = false,
    /**
     * The search key already asked the server about this [query] by itself (#2052 self-review), whatever it answered:
     * it doesn't again; Search the server still does. A new query starts without it.
     */
    val serverAutoAsked: Boolean = false,
    /**
     * Every server match for this [query] (#1339), kept while change events search again; [results] shows those
     * that still pass its filters and aren't another copy of a local result (#1339 review).
     */
    val serverIds: List<Long> = emptyList(),
    /**
     * Search can ask a server: an IMAP or JMAP account's folder (#1572); not the Unified Inbox or a local account.
     * False until the view model has checked.
     */
    val canSearchServer: Boolean = false,
    /** Search is from the Unified Inbox, which searches every account and asks no server (M4-21). */
    val everyAccount: Boolean = false,
    /**
     * The drafts saved on this device that match the query [results] are for (#1300), listed above them; none that
     * is already one of [results].
     */
    val drafts: List<DraftSearchResult> = emptyList(),
    /**
     * How many messages the search for [resultsQuery] looked at without their text, as it was never downloaded
     * (#2052): said under the results. 0 for a query without a word or phrase.
     */
    val unsearched: Int = 0,
    /**
     * The part of [unsearched] whose text was dropped for the account's budget (#2890): older mail whose search
     * text isn't kept on this phone (a downloaded body stays and opens), so no background download brings it back.
     * The rest of [unsearched] is the text still to come.
     */
    val dropped: Int = 0,
    /**
     * The background download is indexing the text still to come now (#2052): for this account, or any from the
     * Unified Inbox.
     */
    val indexing: Boolean = false,
    /**
     * How many rows this device's search returned for [resultsQuery], read a page at a time (#2135): where the next
     * page starts. A search again reads as many, so the pages already shown stay.
     */
    val localRead: Int = 0,
    /** The last page read was full (#2135): more results may follow, read as the list nears its end. */
    val moreResults: Boolean = false,
    /** The next page of results is being read (#2135): a progress row ends the list. */
    val loadingMore: Boolean = false,
    /** Reading the next page failed (#2135): a row with Try again ends the list, and the results shown stay. */
    val moreFailed: Boolean = false,
)

/**
 * [local] and [server] results together, each message once, newest first as the core orders them (#1339).
 * A row in both comes as [local] has it.
 */
internal fun mergeResults(
    local: List<MessageSummary>,
    server: List<MessageSummary>,
): List<MessageSummary> {
    if (server.isEmpty()) return local
    val seen = local.mapTo(HashSet()) { it.id }
    return (local + server.filter { seen.add(it.id) }).sortedWith(NEWEST_FIRST)
}

/** The core's order for search results: newest first, the higher id first on the same date. */
private val NEWEST_FIRST = compareByDescending<MessageSummary> { it.date }.thenByDescending { it.id }

/**
 * This device's results [local] with [page], the next page of them (#2135), each message once: a sync between two
 * pages can shift a row from one into the next. The page follows, as the core reads them in order.
 */
internal fun appendPage(
    local: List<MessageSummary>,
    page: List<MessageSummary>,
): List<MessageSummary> {
    val seen = local.mapTo(HashSet()) { it.id }
    return local + page.filter { seen.add(it.id) }
}

/**
 * This device's results read a page at a time (#2135): [read] rows from the core, [more] when the last was full. [cut]
 * when another query was typed meanwhile, even one typed back since, and the read stopped short (#3228 review): never
 * set, as the list could shrink under the user; the search the typing starts reads its own.
 */
private class LocalRows(
    val rows: List<MessageSummary>,
    val read: Int,
    val more: Boolean,
    val cut: Boolean = false,
)

/**
 * The server's answer to a search (#1339), or every account's together from All inboxes (#1573): [matches] newest
 * first; [asked] when every server there is answered for the query, so nothing is left unasked; [failed] when one
 * couldn't be asked (offline or refused) while another answered; [notAsked] when every server answered that it
 * wasn't asked.
 */
private class ServerAnswer(
    val asked: Boolean,
    val matches: List<MessageSummary>,
    val failed: Boolean,
    val notAsked: Boolean,
    /**
     * From All inboxes, an Inbox the query is for wasn't searched: its account is signed out, or the server search
     * couldn't ask it yet (a JMAP account or folder not synced yet) (#1573 review).
     */
    val leftOut: Boolean = false,
    /** From All inboxes, no account was left to ask: signed out or removed since the check (#1573 review). */
    val noneToAsk: Boolean = false,
    /**
     * The server searched only the folder's newer messages (#2699); from All inboxes, at least one asked Inbox's
     * server did (#3049).
     */
    val incomplete: Boolean = false,
)

/** This state with the query set to [query]; a changed query drops the last one's server search (#1339). */
private fun SearchState.withQuery(query: String): SearchState =
    if (query.trim() == this.query.trim()) {
        copy(query = query)
    } else {
        copy(
            query = query,
            serverSearched = false,
            serverIncomplete = false,
            serverAutoAsked = false,
            serverIds = emptyList(),
        )
    }

/** How long after the last change event shown results are searched again (#1026). */
internal const val RESULTS_REFRESH_MS = 500L

/** Search: local results as you type, then the server's when you press search. */
@HiltViewModel(assistedFactory = SearchViewModel.Factory::class)
class SearchViewModel
    @AssistedInject
    constructor(
        private val core: MailboxCore,
        private val settings: AppSettings,
        // In the Unified Inbox's model (everyAccount), the account search was first opened from: it is kept when
        // the model is reused from another account, so nothing there may depend on it (#1390 self-review).
        @Assisted("account") private val accountId: Long,
        @Assisted("folder") startFolder: Long,
        clock: UndoClock = UndoClock { SystemClock.elapsedRealtime() },
        handOff: UndoHandOff = UndoHandOff(),
    ) : ViewModel() {
        @AssistedFactory
        interface Factory {
            fun create(
                @Assisted("account") accountId: Long,
                @Assisted("folder") folderId: Long,
            ): SearchViewModel
        }

        private val _state =
            MutableStateFlow(SearchState(canSearchServer = false, everyAccount = startFolder == UNIFIED_FOLDER_ID))
        val state: StateFlow<SearchState> = _state.asStateFlow()

        /** The last search opening seen ([claimOpening]); the view model outlives the screen. */
        private var seenOpening = -1

        /**
         * Whether [opening] (the caller's count of times search was opened) is new: true once per
         * opening, so a fresh search selects the old query, and coming back from a result doesn't (#481 review).
         */
        fun claimOpening(opening: Int): Boolean {
            val fresh = opening != seenOpening
            seenOpening = opening
            return fresh
        }

        val recent: StateFlow<List<String>> =
            settings.recentSearches.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), emptyList())

        private var typing: Job? = null

        /** The last submit's search; a new submit replaces it (#1339 review). */
        private var searching: Job? = null

        /**
         * Searching from the Unified Inbox searches every account (M4-21). Fixed for the model's life: its key keeps
         * the Unified Inbox's search apart from an account's ([searchViewModelKey], #1390).
         */
        private val everyAccount = startFolder == UNIFIED_FOLDER_ID

        /** The folder search was opened from, which the server search asks ([showFolder], #1390). */
        private var folderId = startFolder

        /** The check whether [folderId] has a server to ask; a folder shown since replaces it (#1390). */
        private var checking: Job? = null

        /**
         * From All inboxes, the Inbox of each account with a server to ask (#1573), signed-out ones too: they
         * aren't asked, but the search hasn't asked every server while there is one. Set by [checkServer], and read
         * again by each server search, as accounts are added, removed or signed in meanwhile (#1573 self-review).
         */
        private var servers: List<SearchInbox> = emptyList()

        /** One-off messages, as string resources, held until shown: an Undo that came too late (#1369). */
        val notices = PendingEvents<Int>()

        // The reader opened from a result hands its Undo here, as it does to the list (#1369).
        private val offers =
            HandedUndoOffers(handOff, clock) {
                val blocked = it.blocked
                if (blocked != null) {
                    undoBlocked(core, blocked, notices)
                } else if (it is UndoOffer) {
                    undo(it.messageId)
                }
            }

        /** The Undo on offer for a result archived or deleted in the reader, shown for its time left. */
        val undoOffer: StateFlow<ListUndoOffer?> = offers.offer

        /** Undo offers handed over by the reader (or a conversation) and not yet taken. */
        val handedOffers: StateFlow<HandedUndo?> = offers.handed

        /** Notices for swipes refused after their screen had gone. */
        val handedNotices: StateFlow<HandedNotice?> = offers.notices

        /**
         * The index of the last row on screen (#2176), drafts and server matches counted too, so a bound that errs
         * towards reading more; unknown (everything read counts) until the list reports.
         */
        private var shownUpTo = Int.MAX_VALUE

        /** How many times another query was typed (#3228 review): a read begun before is cut short, even if typed back. */
        private var typings = 0

        init {
            checkServer()
            // Shown results follow changes (#1026): a message a sync removed (such as the background refresh after
            // "moved or deleted") leaves them within moments, without searching again. A sync's burst of events
            // gives one search, half a second after the last.
            viewModelScope.launch {
                core.events.filter { it is CoreEvent.MessagesChanged }.collectLatest {
                    delay(RESULTS_REFRESH_MS)
                    // A JMAP account has a server to ask only once its first sync kept a state (#1572 review): a
                    // new account's folder is asked again as its mail arrives, so the button shows without reopening.
                    // So is a new account's Inbox from All inboxes (#1573).
                    if (!_state.value.canSearchServer) checkServer()
                    val query = _state.value.query.trim()
                    if (query.isNotEmpty() && _state.value.results != null) searchLocal(query)
                }
            }
            // The background download ended (#2052): the line under the results stops saying it is getting their text.
            // Each batch it indexed already sent MessagesChanged, which searched again above.
            viewModelScope.launch {
                core.events
                    .filter { it is CoreEvent.BackgroundDownloadEnded && (everyAccount || it.accountId == accountId) }
                    .collectLatest { refreshUnsearched() }
            }
        }

        // Only an IMAP or JMAP account's folder has a server search to offer (#1339 review, #1572); All inboxes has
        // one when an account's Inbox has (#1573).
        private fun checkServer() {
            val folder = folderId
            // The new check is in place before the last one is cancelled: a search waiting on that one resumes
            // when it is, and must find this one to wait for (#1390 review).
            val last = checking
            checking =
                viewModelScope.launch {
                    val can =
                        if (everyAccount) {
                            val found = inboxesWithServers().orEmpty()
                            servers = found
                            found.any { !it.signedOut }
                        } else {
                            try {
                                core.canSearchServer(folder)
                            } catch (_: SyncFailure) {
                                false
                            }
                        }
                    if (folder == folderId) _state.update { it.copy(canSearchServer = can) }
                }
            last?.cancel()
        }

        /**
         * Each account's Inbox with a server to ask (#1573), or null when the accounts couldn't be read: a failure,
         * not "none to ask" (#1573 review).
         */
        private suspend fun inboxesWithServers(): List<SearchInbox>? = readInboxes()?.second

        /** Every account's Inbox, and those with a server to ask (#1573 review); null as [inboxesWithServers]. */
        private suspend fun readInboxes(): Pair<List<SearchInbox>, List<SearchInbox>>? =
            try {
                val all = core.searchInboxes()
                all to all.filter { core.canSearchServer(it.folderId) }
            } catch (_: SyncFailure) {
                null
            }

        /**
         * Search is opened from [folder] now (#1390): the model is kept per account, as its query and results
         * are, and follows the folder the screen shows. The server is asked about the new folder: the last
         * folder's server matches leave the results at once (#1390 review), a server search for it in flight is
         * ignored when it answers, and whether there is a server to ask is checked again. The shown query is
         * searched locally again, as the results are for the whole account, so a local match the server also
         * found comes back and the drafts listed with the results come out right (#1390 self-review). Ignored
         * when it would cross between the Unified Inbox and an account, which have models of their own.
         *
         * Returns whether it searched again, so the screen coming back doesn't search a second time.
         */
        fun showFolder(folder: Long): Boolean {
            if (folder == folderId || (folder == UNIFIED_FOLDER_ID) != everyAccount) return false
            folderId = folder
            _state.update {
                it.copy(
                    canSearchServer = false,
                    searchingServer = false,
                    serverSearched = false,
                    serverIncomplete = false,
                    // The search key may ask the new folder's server about the same query (#2052 review).
                    serverAutoAsked = false,
                    serverIds = emptyList(),
                    results = it.results?.filter { r -> r.id !in it.serverIds },
                )
            }
            checkServer()
            val query = _state.value.query.trim()
            if (query.isEmpty() || _state.value.results == null) return false
            viewModelScope.launch { searchLocal(query) }
            return true
        }

        /** Searches locally a moment after typing stops. */
        fun onQueryChange(query: String) {
            // Nor with the last one's scroll position: a refresh reads everything until the list reports (#2176). A
            // space typed is the same query, and its list stays where it is (#3228 self-review).
            if (query.trim() != _state.value.query.trim()) {
                shownUpTo = Int.MAX_VALUE
                typings++
            }
            // A new query starts without the last one's failure (#808 review).
            _state.update { it.withQuery(query).copy(filters = core.searchFilters(query), failed = false) }
            typing?.cancel()
            typing =
                viewModelScope.launch {
                    delay(TYPING_PAUSE_MS)
                    searchLocal(query)
                }
        }

        /**
         * The search key: local results now, and remembers the query. The server is asked by itself only when that
         * can find what this phone couldn't (#2052, [asksUnasked]); its matches are added to the results (#1339). A
         * server search that fails says nothing here: the local results stand.
         */
        fun submit() = search(fromButton = false)

        /** Search the server: as [submit], and says so when the server couldn't be searched (#1339 review). */
        fun searchServer() = search(fromButton = true)

        private fun search(fromButton: Boolean) {
            val query = _state.value.query.trim()
            if (query.isEmpty()) return
            typing?.cancel()
            // A server search cancelled here never says it ended: no progress bar left on for it, whether this one
            // asks the server or not (#2052 review).
            searching?.cancel()
            _state.update { it.copy(searchingServer = false) }
            searching =
                viewModelScope.launch {
                    settings.addRecentSearch(query)
                    searchLocal(query)
                    // A folder just shown is still being checked (#1390 self-review): wait for its answer. A
                    // folder shown during the wait replaces the check, so wait for that one then (#1390 review).
                    do {
                        val check = checking
                        check?.join()
                    } while (check !== checking)
                    val folder = folderId
                    // A local account's folder has no server to ask (#1339 review); All inboxes asks each account's
                    // Inbox (#1573).
                    if (!_state.value.canSearchServer) return@launch
                    if (!fromButton && !asksUnasked(query, folder)) return@launch
                    _state.update {
                        // Asked for this query only: one typed meanwhile is still unasked (#2052 review).
                        val auto = !fromButton && it.query.trim() == query
                        it.copy(searchingServer = true, serverAutoAsked = it.serverAutoAsked || auto)
                    }
                    val found = askServer(folder, query)
                    // Another folder shown meanwhile ([showFolder], #1390): this answer is for the last one.
                    if (folder != folderId) return@launch
                    if (found == null) {
                        // Offline or refused: the local results stand, and the server is still not asked as far as
                        // the screen says. Search the server says why nothing came, for the query still shown
                        // (#1339 review); the search key doesn't, as it never promised the server.
                        val current = _state.value.query.trim() == query
                        _state.update { it.copy(searchingServer = false) }
                        if (fromButton && current) {
                            notices.post(
                                if (everyAccount) R.string.search_servers_failed else R.string.search_server_failed,
                            )
                        }
                        return@launch
                    }
                    // The folder wasn't asked: nothing in the query the server can search, or its in: or account:
                    // leaves the folder out. Search the server says so rather than seem to do nothing (#1339 review).
                    // From All inboxes, one account's server failed while another's answered: its matches show, and
                    // Search the server says the search wasn't complete (#1573).
                    if (fromButton && _state.value.query.trim() == query && folder == folderId) {
                        // A signed-out or not yet synced account's Inbox wasn't searched: said, rather than seem to
                        // do nothing (#1573 review).
                        if (found.noneToAsk) {
                            notices.post(R.string.search_servers_none_to_ask)
                        } else if (found.failed) {
                            notices.post(R.string.search_some_servers_failed)
                        } else if (found.leftOut) {
                            notices.post(R.string.search_some_inboxes_not_searched)
                        } else if (found.notAsked) {
                            notices.post(
                                if (everyAccount) {
                                    R.string.search_servers_not_asked
                                } else {
                                    R.string.search_server_not_asked
                                },
                            )
                        }
                    }
                    // The just-stored matches are found locally too now; a failed read keeps the results shown.
                    val startedAt = readFor(query)
                    // A read cut short by typing is as one that failed: the rows shown stay (#3228 review).
                    val localFound = findLocal(query) { pagesFor(query) }?.takeUnless { it.cut }
                    val local = localFound?.rows
                    val ids = found.matches.map { it.id }
                    val before = _state.value
                    val localShown = local ?: before.results.orEmpty().filter { it.id !in before.serverIds }
                    val matches = matchesNow(query, ids, localShown) ?: found.matches
                    val results = mergeResults(localShown, matches)
                    // A draft whose copy the server just matched is listed once, as that message (#1300). A failed
                    // read shows no drafts, as one shown before may now be listed as its copy, and says it failed.
                    val drafts = findDrafts(query, results)
                    // The headers just stored have no text yet: they count as unsearched too.
                    val (unsearched, dropped, indexing) = unsearchedHint(query)
                    var shorter = false
                    var outgrown = false
                    _state.update {
                        shorter = false
                        outgrown = false
                        // The rows listed now with these matches, the last answer's left out: a page added while
                        // this was merged stays (#2135 self-review).
                        val listed = it.results.orEmpty().filter { r -> r.id !in it.serverIds }
                        val intoListed = { mergeResults(listed, matches) }
                        when {
                            // Another folder shown while this was merged: its own search shows, not this answer
                            // for the last folder (#1390 review).
                            folder != folderId -> it
                            // Only for the query it was asked for (#808).
                            it.query.trim() != query -> it.copy(searchingServer = false)
                            // A page was added while this read the local results (#2135): its rows stay, with these
                            // matches, and the local search reads them all again, so a failed read still lists the
                            // matches (#2135 self-review).
                            // So was the list scrolled past what this read (#3166): it stays, and is read again
                            // as far as it now shows.
                            localFound != null &&
                                it.resultsQuery == query &&
                                (it.localRead > startedAt || it.outgrew(query, localFound)) -> {
                                shorter = true
                                outgrown = it.localRead <= startedAt
                                it.copy(
                                    searchingServer = false,
                                    serverSearched = found.asked,
                                    serverIncomplete = found.asked && found.incomplete,
                                    serverIds = ids,
                                    results = intoListed(),
                                    unsearched = unsearched,
                                    dropped = dropped,
                                    indexing = indexing,
                                )
                            }
                            else -> {
                                val merged =
                                    it.copy(
                                        searchingServer = false,
                                        serverSearched = found.asked,
                                        serverIncomplete = found.asked && found.incomplete,
                                        serverIds = ids,
                                        // A failed local read merges into the rows listed now, not those listed
                                        // when this began.
                                        results =
                                            if (local == null && it.resultsQuery == query) intoListed() else results,
                                        drafts = drafts.orEmpty(),
                                        resultsQuery = query,
                                        failed = drafts == null || (if (local == null) it.failed else false),
                                        unsearched = unsearched,
                                        dropped = dropped,
                                        indexing = indexing,
                                    )
                                if (localFound == null) merged else merged.readLocal(localFound)
                            }
                        }
                    }
                    if (shorter) searchLocal(query, outgrown)
                }
        }

        /**
         * Whether the search key asks the server about [query] in [folder] without a tap (#2052): only when this
         * phone found no message for it, some messages of that folder, the one the server is asked about, have text
         * never downloaded, and the network is one the "Download messages in the background" setting allows (the
         * core decides). Otherwise the line under the results offers Search the server. Once the search key asked
         * for the query, or the server answered it, the key doesn't ask again; the button still does. When the search
         * on this phone failed, nothing says what it couldn't find, so the server is asked on that network alone, as
         * before #2052 (#2052 review).
         */
        private suspend fun asksUnasked(
            query: String,
            folder: Long,
        ): Boolean {
            val now = _state.value
            if (now.query.trim() != query || now.serverSearched || now.serverAutoAsked) return false
            if (now.failed && now.results == null) return core.searchMayAskServer()
            if (now.resultsQuery != query) return false
            if (now.results?.isEmpty() != true || now.unsearched <= 0) return false
            val unasked =
                if (everyAccount) {
                    // From All inboxes, the Inboxes the servers are asked about (#1573), read again as Search the
                    // servers does: an account added, signed back in or removed since the last check counts as it is
                    // now (#1573 review).
                    inboxesWithServers()
                        .orEmpty()
                        .filterNot { it.signedOut }
                        .sumOf { core.unsearchedTextCount(it.accountId, query, it.folderId) }
                } else {
                    core.unsearchedTextCount(accountId, query, folder)
                }
            if (unasked <= 0) return false
            return core.searchMayAskServer()
        }

        /**
         * Asks the server about [query] in [folder] (#1339), or from All inboxes each account's Inbox side by side
         * (#1573): null when none could be asked (offline or refused).
         */
        private suspend fun askServer(
            folder: Long,
            query: String,
        ): ServerAnswer? {
            if (!everyAccount) {
                val found =
                    try {
                        core.searchServer(folder, query)
                    } catch (_: SyncFailure) {
                        return null
                    }
                return ServerAnswer(
                    found.asked,
                    found.matches,
                    failed = false,
                    notAsked = !found.asked,
                    incomplete = found.incomplete,
                )
            }
            val (inboxes, servers) = readInboxes() ?: return null
            this.servers = servers
            val asking = servers.filterNot { it.signedOut }
            if (asking.isEmpty()) {
                // No account left to ask: signed out or removed since the check (#1573 review). Not a failure: the
                // button goes until the check finds one again, and Search the servers says why.
                _state.update { it.copy(canSearchServer = false) }
                return ServerAnswer(
                    asked = false,
                    matches = emptyList(),
                    failed = false,
                    notAsked = false,
                    noneToAsk = true,
                )
            }
            // Every answer is merged once, when the last has come or failed (#1573).
            val answers =
                coroutineScope {
                    asking
                        .map { inbox ->
                            async {
                                try {
                                    inbox to core.searchServer(inbox.folderId, query)
                                } catch (_: SyncFailure) {
                                    null
                                }
                            }
                        }.awaitAll()
                }
            val answered = answers.filterNotNull()
            if (answered.isEmpty()) return null
            // Each account's matches name their account and its colour, should the rows not be read again
            // ([matchesNow], #1573 self-review); the same message in two accounts is two messages. At most a page of
            // them, newest first.
            val matches =
                answered
                    .flatMap { (inbox, found) ->
                        found.matches.map { it.copy(accountId = inbox.accountId, accountColor = inbox.color) }
                    }.sortedWith(NEWEST_FIRST)
                    .take(LIMIT)
            val failed = answered.size < answers.size
            val anyAsked = answered.any { it.second.asked }
            // An Inbox not searched counts as searched only when the server wouldn't ask it anyway (#1573 review): a
            // local account's, or one the query's account: or in: leaves out. A signed-out account's, one that answered
            // it wasn't asked, or one with no server to ask yet (a JMAP account before its first sync) wasn't
            // searched. When none was asked, the query has nothing a server can search, or names no Inbox: said as
            // not asked.
            val withServer = servers.map { it.folderId }.toSet()
            val unasked =
                inboxes.filterNot { it.folderId in withServer } + servers.filter { it.signedOut } +
                    answered.filterNot { it.second.asked }.map { it.first }
            val leftOut = anyAsked && unasked.any { core.searchServerWouldAsk(query, it.folderId) }
            return ServerAnswer(
                // A failed server, or an Inbox left out, wasn't searched: the search isn't complete.
                asked = !failed && !leftOut && anyAsked,
                matches = matches,
                failed = failed,
                notAsked = !failed && !anyAsked,
                leftOut = leftOut,
                // One server that searched only its Inbox's newer messages makes the whole answer partial (#3049).
                incomplete = answered.any { (_, found) -> found.asked && found.incomplete },
            )
        }

        /**
         * How many messages a search for [query] looked at without their text (#2052), how many of those had their
         * text dropped for the budget (#2890), and whether a background download is indexing the rest now (one running
         * for a folder that holds some of them, #2144): this account's, or every account's from the Unified Inbox.
         */
        private suspend fun unsearchedHint(query: String): UnsearchedHint {
            val account = if (everyAccount) null else accountId
            val count = core.unsearchedTextCount(account, query)
            if (count <= 0) return UnsearchedHint(0, 0, false)
            val dropped = core.droppedTextCount(account, query).coerceIn(0, count)
            return UnsearchedHint(count, dropped, count > dropped && core.indexingText(account, query))
        }

        /** The line under the results said again for the query they are for (#2052). */
        private suspend fun refreshUnsearched() {
            val query = _state.value.query.trim()
            if (query.isEmpty() || _state.value.resultsQuery != query) return
            val (unsearched, dropped, indexing) = unsearchedHint(query)
            _state.update {
                if (it.resultsQuery != query) {
                    it
                } else {
                    it.copy(unsearched = unsearched, dropped = dropped, indexing = indexing)
                }
            }
        }

        /** A chip turned an on/off filter on or off. */
        fun onFlag(
            flag: SearchFlag,
            on: Boolean,
        ) = onQueryChange(core.searchWithFlag(_state.value.query, flag, on))

        /** The From chip: starts a `from:` term to type into, or removes the ones there are. */
        fun onFrom() {
            val query = _state.value.query
            if (_state.value.filters.from
                    .isEmpty()
            ) {
                val start = if (query.isBlank() || query.endsWith(" ")) query else "$query "
                _state.update { it.withQuery("${start}from:") }
            } else {
                onQueryChange(core.searchWithoutFrom(query))
            }
        }

        /** The Date chip: from [afterDay] to [beforeDay] (exclusive), days since 1970; nulls remove it. */
        fun onDates(
            afterDay: Long?,
            beforeDay: Long?,
        ) = onQueryChange(core.searchWithDates(_state.value.query, afterDay, beforeDay))

        /** The Account chip: only mail of the account with address [email], or every account with null. */
        fun onAccount(email: String?) = onQueryChange(core.searchWithAccount(_state.value.query, email))

        /** The Colour chip (#262): only messages with colour flag [label], or any with null. */
        fun onLabel(label: ColourFlag?) = onQueryChange(core.searchWithLabel(_state.value.query, label))

        fun useRecent(query: String) {
            _state.update { it.withQuery(query).copy(filters = core.searchFilters(query)) }
            submit()
        }

        fun clearRecent() {
            viewModelScope.launch { settings.clearRecentSearches() }
        }

        /**
         * Search shows again, such as after compose (#1300 self-review): the results are searched again, so a draft
         * saved, sent or discarded meanwhile shows as it is now. Nothing before a first search.
         */
        fun shownAgain() {
            // An account signed in again elsewhere brings the button back (#1573 review).
            if (!_state.value.canSearchServer) checkServer()
            val query = _state.value.query.trim()
            if (query.isEmpty() || _state.value.results == null) return
            viewModelScope.launch { searchLocal(query) }
        }

        /** Try again after a failed search (#792). */
        fun retry() {
            val query = _state.value.query.trim()
            viewModelScope.launch { searchLocal(query) }
        }

        /**
         * Reads this device's results for [query] and lists them. [outgrown]: this is already the read again of one
         * the list scrolled past (#3166 self-review); if the list outgrows it too, it reads on from where it stopped
         * (#3231), so scrolling on during a refresh neither reads from the first page again nor shrinks the list.
         */
        private suspend fun searchLocal(
            query: String,
            outgrown: Boolean = false,
        ) {
            if (query.isBlank()) {
                _state.update { it.copy(results = null, drafts = emptyList(), failed = false, moreResults = false) }
                return
            }
            val startedAt = readFor(query.trim())
            val typed = typings
            var read = findLocal(query, typed) { pagesFor(query.trim()) }
            while (true) {
                if (read == null) {
                    failedFor(query)
                    return
                }
                // Cut short by typing (#3228 review): the search the typing started lists its own rows.
                if (read.cut) return
                if (!listLocal(query, outgrown, startedAt, read)) return
                // The list outgrew the read again too (#3231): the pages after it, then listed again. By offset, as
                // paging reads ([nextPage]): a sync that moves rows meanwhile starts a refresh of its own, from the
                // first page. A page that can't be read fails like the first read: the rows shown stay.
                read = findLocal(query, typed, from = read) { pagesFor(query.trim()) }
            }
        }

        /**
         * Lists [read], this device's results for [query] (see [searchLocal]); false when done, true when it is a
         * read again ([outgrown]) the list scrolled past once more, which reads on from where it stopped (#3231).
         */
        private suspend fun listLocal(
            query: String,
            outgrown: Boolean,
            startedAt: Int,
            read: LocalRows,
        ): Boolean {
            val found = read.rows
            // The server's matches for this query stay listed (#1339), as stored now: one a sync removed leaves,
            // and one its filters no longer keep is hidden but kept, to show again when they do (#1339 review).
            val before = _state.value
            val asked = if (before.query.trim() == query.trim()) before.serverIds else emptyList()
            val matches =
                matchesNow(query.trim(), asked, found)
                    ?: before.results.orEmpty().filter { it.id in asked && found.none { row -> row.id == it.id } }
            val results = mergeResults(found, matches)
            // Drafts after messages, so a draft already listed as a message isn't listed twice (#1300). A failed
            // read is said, never "no drafts", and the messages found still show.
            val drafts = findDrafts(query.trim(), results)
            val (unsearched, dropped, indexing) = unsearchedHint(query.trim())
            // Only if the query hasn't changed meanwhile, and no newer server search answered (it lists its own).
            var shorter = false
            var again = outgrown
            var readOn = false
            _state.update {
                shorter = false
                again = outgrown
                readOn = false
                when {
                    it.query.trim() != query.trim() -> it
                    // A fresh list per answer, so identity tells a newer one even with the same ids.
                    it.serverIds !== asked && (asked.isNotEmpty() || it.serverIds.isNotEmpty()) -> it
                    // A page was added while this read (#2135), or the list was scrolled past what it read (#3166):
                    // its rows stay, and the search reads as far as the list now reaches.
                    it.resultsQuery == query.trim() &&
                        (it.localRead > startedAt || (!outgrown && it.outgrew(query.trim(), read))) -> {
                        shorter = true
                        again = outgrown || it.localRead <= startedAt
                        it
                    }
                    // Scrolled past the read again too (#3231): read on rather than shrink the list.
                    outgrown && it.resultsQuery == query.trim() && it.outgrew(query.trim(), read) -> {
                        readOn = true
                        it
                    }
                    else ->
                        it
                            .copy(
                                results = results,
                                drafts = drafts.orEmpty(),
                                failed = drafts == null,
                                resultsQuery = query.trim(),
                                unsearched = unsearched,
                                dropped = dropped,
                                indexing = indexing,
                            ).readLocal(read)
                }
            }
            if (shorter) searchLocal(query, again)
            return readOn
        }

        /**
         * This device's search for [query] failed (#792): said, and the results found before stay, but only results
         * of this same query: another query's would be listed as if they matched (#808 review).
         */
        private fun failedFor(query: String) {
            _state.update {
                when {
                    it.query.trim() != query.trim() -> it
                    it.resultsQuery == query.trim() -> it.copy(failed = true)
                    else ->
                        it.copy(
                            failed = true,
                            results = null,
                            drafts = emptyList(),
                            unsearched = 0,
                            dropped = 0,
                            indexing = false,
                            moreResults = false,
                            moreFailed = false,
                        )
                }
            }
        }

        /**
         * The drafts saved on this device matching [query] (#1300), without those already in [shown]; null when they
         * couldn't be read.
         */
        private suspend fun findDrafts(
            query: String,
            shown: List<MessageSummary>,
        ): List<DraftSearchResult>? =
            try {
                core.searchDrafts(if (everyAccount) null else accountId, query, shown.map { it.id }, DRAFT_LIMIT)
            } catch (_: SyncFailure) {
                null
            }

        /**
         * The server matches [ids] for [query] as stored now, without those its filters no longer keep or that are
         * another copy of a message in [local] (#1339 review); null when they couldn't be read.
         */
        private suspend fun matchesNow(
            query: String,
            ids: List<Long>,
            local: List<MessageSummary>,
        ): List<MessageSummary>? =
            if (ids.isEmpty()) {
                emptyList()
            } else {
                try {
                    if (everyAccount) {
                        // Every account's server matches, each row naming its account (#1573).
                        core.searchMatchesNowEveryAccount(query, ids, local.map { it.id })?.take(LIMIT)
                    } else {
                        core.searchMatchesNow(accountId, query, ids, local.map { it.id })
                    }
                } catch (_: SyncFailure) {
                    null
                }
            }

        /**
         * This device's results for [query], at least [upTo] rows of them where there are as many (#2135), or null
         * when they couldn't be read. [upTo] is asked after each page, so a list scrolled on meanwhile is read as far
         * (#3166). Another query typed meanwhile ends the read after its page, [LocalRows.cut]: the bound, reset for
         * the new query, would read every page paged in (#3228 review); [typed] is the count of queries typed when the
         * search began. [from]: a read to go on from, its rows kept and the pages after it read (#3231).
         */
        private suspend fun findLocal(
            query: String,
            typed: Int = typings,
            from: LocalRows? = null,
            upTo: () -> Int,
        ): LocalRows? {
            val rows = from?.rows.orEmpty().toMutableList()
            val seen = rows.mapTo(HashSet()) { it.id }
            var read = from?.read ?: 0
            while (true) {
                val page = pageOf(query, read) ?: return null
                read += page.size
                page.filterTo(rows) { seen.add(it.id) }
                val more = page.size == LIMIT
                if (more && typings != typed) return LocalRows(rows, read, more, cut = true)
                if (!more || read >= upTo()) return LocalRows(rows, read, more)
            }
        }

        /** The page of this device's results for [query] from the [offset]th on (#2135), or null when unread. */
        private suspend fun pageOf(
            query: String,
            offset: Int,
        ): List<MessageSummary>? =
            try {
                if (everyAccount) {
                    core.searchAllAccounts(query, LIMIT, offset)
                } else {
                    core.searchMessages(accountId, null, query, LIMIT, offset)
                }
            } catch (_: SyncFailure) {
                null
            }

        /**
         * How many rows a search of [query] reads (#2135, #2176): the rows on screen and one page past them, so a
         * refresh after deep paging costs a bounded number of reads, whatever was paged in (the list reports what is
         * on screen, [onShown]; unreported, all that was read); one page for another query. The rest is read again as
         * the list nears its end.
         */
        private fun pagesFor(
            query: String,
            now: SearchState = _state.value,
        ): Int {
            if (now.resultsQuery != query) return LIMIT
            val wanted = (shownUpTo.toLong() + 1 + 2L * LIMIT - 1) / LIMIT * LIMIT
            return maxOf(minOf(now.localRead.toLong(), wanted).toInt(), LIMIT)
        }

        /**
         * Whether [read], begun before the list scrolled on, stops short of what a read now would reach while more
         * rows exist (#3166): set as it is, the list would shrink under the user, back to where they were when it
         * began.
         */
        private fun SearchState.outgrew(
            query: String,
            read: LocalRows,
        ): Boolean = read.more && read.read < pagesFor(query, this)

        /** How many rows of [query]'s results are read now: what a search again compares to see a page added (#2135). */
        private fun readFor(query: String): Int {
            val now = _state.value
            return if (now.resultsQuery == query) now.localRead else 0
        }

        /** The list reports the index of its last visible result, so a refresh reads no further than that (#2176). */
        fun onShown(lastIndex: Int) {
            shownUpTo = lastIndex
        }

        /** This state with [read] as the rows this device's search has returned (#2135). */
        private fun SearchState.readLocal(read: LocalRows) =
            copy(localRead = read.read, moreResults = read.more, moreFailed = false)

        /**
         * The next page of results, as the list nears its end (#2135): added under those shown, each message once.
         * Nothing while one is read, after the last, or after one failed ([retryMore] asks again). Its answer is
         * dropped when the results changed meanwhile (another query, folder or search again): the list asks again
         * if its end is still near.
         */
        fun loadMore() {
            val before = _state.value
            if (before.moreFailed) return
            nextPage(before)
        }

        /**
         * [shown] with [page] (#2135). With server matches shown, they are checked again against the local rows: one
         * whose other copy the page holds leaves, as the local search lists one copy of each message (#1339 review),
         * and the rest go in date order among the local rows.
         */
        private suspend fun withPage(
            query: String,
            before: SearchState,
            shown: List<MessageSummary>,
            page: List<MessageSummary>,
        ): List<MessageSummary> {
            if (before.serverIds.isEmpty()) return appendPage(shown, page)
            val local = appendPage(shown.filter { it.id !in before.serverIds }, page)
            val matches =
                matchesNow(query, before.serverIds, local)
                    ?: shown.filter { r -> r.id in before.serverIds && local.none { it.id == r.id } }
            return mergeResults(local, matches)
        }

        /** Try again after the next page of results couldn't be read (#2135). */
        fun retryMore() = nextPage(_state.value)

        private fun nextPage(before: SearchState) {
            val query = before.query.trim()
            val shown = before.results ?: return
            if (!before.moreResults || before.loadingMore || query.isEmpty() || before.resultsQuery != query) return
            _state.update { it.copy(loadingMore = true, moreFailed = false) }
            viewModelScope.launch {
                val page = pageOf(query, before.localRead)
                val results = page?.let { withPage(query, before, shown, it) }
                // A draft whose copy the page holds is listed once, as that message (#1300).
                val drafts =
                    if (results != null && before.drafts.isNotEmpty()) findDrafts(query, results) else before.drafts
                _state.update {
                    when {
                        it.results !== shown || it.resultsQuery != query -> it.copy(loadingMore = false)
                        page == null || results == null -> it.copy(loadingMore = false, moreFailed = true)
                        else ->
                            it.copy(
                                results = results,
                                drafts = drafts ?: it.drafts,
                                localRead = it.localRead + page.size,
                                moreResults = page.size == LIMIT,
                                loadingMore = false,
                            )
                    }
                }
            }
        }

        /** Whether search takes what was handed for [accountId]: its own account's, any when it searches all. */
        fun takesFor(accountId: Long): Boolean = takesHandedFor(accountId, this.accountId, everyAccount)

        fun undoTimeLeft(offer: ListUndoOffer): Long = offers.timeLeft(offer)

        fun takeHanded(handed: HandedUndo): Boolean = offers.takeHanded(handed)

        fun takeNotice(notice: HandedNotice): Boolean = offers.takeNotice(notice)

        fun undoOfferDone(offer: ListUndoOffer) = offers.done(offer)

        /** Search left the screen (not a rotation): its Undo on show goes to the list, or back here later. */
        fun closed() = offers.handBack()

        /** The snackbar's Undo, run once however often it's asked (#1135). */
        fun undoOnce(offer: ListUndoOffer) = offers.undoOnce(offer)

        private fun undo(messageId: Long) {
            viewModelScope.launch {
                val undone =
                    try {
                        core.undoAction(messageId)
                    } catch (_: ActionFailure) {
                        false
                    }
                if (!undone) notices.post(R.string.swipe_undo_too_late)
            }
        }

        companion object {
            const val TYPING_PAUSE_MS = 250L

            /** Results read at a time (#2135): the first page, and each one after as the list nears its end. */
            const val LIMIT = 200

            /** Rows from the end of the list at which the next page is read (#2135). */
            const val LOAD_MORE_THRESHOLD = 20

            /** Most drafts listed (#1300); the core caps it at 50 too. */
            const val DRAFT_LIMIT = 50
        }
    }

/**
 * The key of search's view model (#1390): one for the Unified Inbox, which searches every account, and one per
 * account otherwise. Whether it searches every account is fixed when the model is made; the folder within an
 * account it follows ([SearchViewModel.showFolder]).
 */
internal fun searchViewModelKey(
    accountId: Long,
    folderId: Long,
): String = if (folderId == UNIFIED_FOLDER_ID) "search-all" else "search-$accountId"

@Composable
fun SearchScreen(
    accountId: Long,
    folderId: Long,
    onOpenMessage: (Long) -> Unit,
    onBack: () -> Unit,
    /** Opens a draft saved on this device in compose, by its id (#1300). */
    onOpenDraft: (Long) -> Unit,
    accounts: List<AccountSummary> = emptyList(),
    /** How many times search has been opened; a new value means a fresh search (#397, #481 review). */
    opening: Int = 0,
    /** The message open in the other pane, marked in the list (#1450): by its ids; none in one pane. */
    openMessageIds: Set<Long> = emptySet(),
    viewModel: SearchViewModel =
        hiltViewModel<SearchViewModel, SearchViewModel.Factory>(
            key = searchViewModelKey(accountId, folderId),
            creationCallback = { factory -> factory.create(accountId, folderId) },
        ),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val recent by viewModel.recent.collectAsStateWithLifecycle()
    // Asked once each time the screen enters composition: only a new opening selects the old query.
    val fresh = remember(viewModel) { viewModel.claimOpening(opening) }
    // The model is kept per account; the server search asks the folder shown now (#1390).
    // Compose replaces this screen while a draft is edited; coming back shows the drafts as they are now (#1300).
    // Once: a folder shown since already searched again (#1390 review).
    LaunchedEffect(viewModel, folderId) { if (!viewModel.showFolder(folderId)) viewModel.shownAgain() }
    val snackbar = remember { SnackbarHostState() }
    val resources = LocalResources.current
    CollectPending(viewModel.notices) {
        // A notice saying the servers weren't all searched is the only sign of it: it stays for the long time, with a
        // close button (#1573 QA). Not until closed: the reader's Undo, which also makes it give way, may queue.
        val server = it != R.string.swipe_undo_too_late
        snackbar.showSnackbar(
            resources.getString(it),
            withDismissAction = server,
            duration = if (server) SnackbarDuration.Long else SnackbarDuration.Short,
        )
    }
    // The reader's Undo for a result (#1369), as the list shows it: the newest only, for its time left.
    LaunchedEffect(viewModel) {
        followUndoOffers(
            offers = viewModel.undoOffer,
            timeLeft = viewModel::undoTimeLeft,
            show = { offer, timeLeft ->
                // A server notice shown for the long time gives way, so the Undo's few seconds aren't spent behind
                // it (#1573 review).
                snackbar.currentSnackbarData
                    ?.takeIf { it.visuals.actionLabel == null && it.visuals.withDismissAction }
                    ?.dismiss()
                showListUndo(snackbar, resources, offer, timeLeft)
            },
            onUndo = viewModel::undoOnce,
            onDone = viewModel::undoOfferDone,
            dismissShowing = snackbar::dismissShownUndo,
        )
    }
    // What the reader opened from a result hands over: this search's account's, or any when it searches all.
    LaunchedEffect(viewModel) {
        viewModel.handedOffers.collect { handed ->
            if (handed != null && viewModel.takesFor(handed.accountId)) viewModel.takeHanded(handed)
        }
    }
    LaunchedEffect(viewModel) {
        viewModel.handedNotices.collect { notice ->
            if (notice != null && viewModel.takesFor(notice.accountId) && viewModel.takeNotice(notice)) {
                snackbar.showSnackbar(resources.getString(notice.message))
            }
        }
    }
    // Leaving (not a rotation): an Undo still on show goes to the list (#1369 review). In one pane a message
    // opened from a result replaces this screen too; what it handed comes back here when search shows again,
    // for its time left, as nothing else takes it meanwhile.
    val activity = LocalActivity.current
    DisposableEffect(viewModel) {
        onDispose { if (activity?.isChangingConfigurations != true) viewModel.closed() }
    }
    SearchContent(
        snackbar = snackbar,
        onUndoTapped = { if (it is ListUndoOffer) viewModel.undoOnce(it) },
        selectQuery = fresh,
        state = state,
        recent = recent,
        onQueryChange = viewModel::onQueryChange,
        onSubmit = viewModel::submit,
        onSearchServer = viewModel::searchServer,
        onRecent = viewModel::useRecent,
        onClearRecent = viewModel::clearRecent,
        onOpenMessage = onOpenMessage,
        onBack = onBack,
        onRetry = viewModel::retry,
        onLoadMore = viewModel::loadMore,
        onShown = viewModel::onShown,
        onRetryMore = viewModel::retryMore,
        onOpenDraft = onOpenDraft,
        chips =
            SearchChipActions(
                accounts = accounts,
                onFlag = viewModel::onFlag,
                onFrom = viewModel::onFrom,
                onDates = viewModel::onDates,
                onAccount = viewModel::onAccount,
                onLabel = viewModel::onLabel,
            ),
        openMessageIds = openMessageIds,
    )
}

/**
 * The value to show in the search field: [current] while it still holds [query] (keeping the user's cursor),
 * otherwise [query] with the cursor at the end, because something other than typing changed it.
 */
internal fun fieldValueFor(
    current: TextFieldValue,
    query: String,
): TextFieldValue = if (current.text == query) current else TextFieldValue(query, TextRange(query.length))

/** What the search chips (M4-21) can do. [accounts] fills the Account chip, shown with two or more. */
data class SearchChipActions(
    val accounts: List<AccountSummary> = emptyList(),
    val onFlag: (SearchFlag, Boolean) -> Unit = { _, _ -> },
    val onFrom: () -> Unit = {},
    val onDates: (Long?, Long?) -> Unit = { _, _ -> },
    val onAccount: (String?) -> Unit = {},
    val onLabel: (ColourFlag?) -> Unit = {},
)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SearchContent(
    state: SearchState,
    recent: List<String>,
    onQueryChange: (String) -> Unit,
    onSubmit: () -> Unit,
    onSearchServer: () -> Unit = onSubmit,
    onRecent: (String) -> Unit,
    onClearRecent: () -> Unit,
    onOpenMessage: (Long) -> Unit,
    onBack: () -> Unit,
    /** Try again after a failed search (#792). */
    onRetry: () -> Unit = {},
    /** The next page of results, as the list nears its end (#2135). */
    onLoadMore: () -> Unit = {},
    /** The index of the last result on screen (#2176): a refresh reads no further than a page past it. */
    onShown: (Int) -> Unit = {},
    /** Try again after the next page couldn't be read (#2135). */
    onRetryMore: () -> Unit = {},
    /** Opens a draft saved on this device in compose, by its id (#1300). */
    onOpenDraft: (Long) -> Unit = {},
    chips: SearchChipActions = SearchChipActions(),
    /** A fresh opening: the old query starts selected, so typing replaces it (#397). */
    selectQuery: Boolean = false,
    snackbar: SnackbarHostState = remember { SnackbarHostState() },
    /** An Undo tapped, told at the click so a rotation in the same frame can't lose it (#1135). */
    onUndoTapped: (offer: Any) -> Unit = {},
    /** The message open in the other pane, marked in the list (#1450): by its ids; none in one pane. */
    openMessageIds: Set<Long> = emptySet(),
) {
    val focus = remember { FocusRequester() }
    val keyboard = LocalSoftwareKeyboardController.current
    val focusManager = LocalFocusManager.current
    LaunchedEffect(Unit) { focus.requestFocus() }
    // The field's own text and cursor. When the query changes from outside the field (a chip, a recent search),
    // the cursor goes to the end, so typing continues after the new term rather than at the old position.
    // Opened again with the last query still there (the view model outlives the screen), it starts selected,
    // so typing replaces it instead of adding to it (#397). Back from a result, the cursor is at the end.
    var typed by remember {
        val start = if (selectQuery) 0 else state.query.length
        mutableStateOf(TextFieldValue(state.query, TextRange(start, state.query.length)))
    }
    val field = fieldValueFor(typed, state.query)
    // Remember the moved cursor too, so a later chip that restores an earlier query doesn't bring back an old cursor.
    SideEffect { if (typed != field) typed = field }
    Scaffold(
        snackbarHost = { UndoSnackbarHost(snackbar, onUndoTapped, Modifier.imePadding()) },
        topBar = {
            MailcraneTopBar(
                navigationIcon = {
                    IconButton(onClick = onBack) {
                        Icon(
                            painter = painterResource(R.drawable.ic_mc_back),
                            contentDescription = stringResource(R.string.settings_back),
                        )
                    }
                },
                title = {
                    TextField(
                        value = field,
                        onValueChange = {
                            typed = it
                            if (it.text != state.query) onQueryChange(it.text)
                        },
                        placeholder = { Text(stringResource(R.string.search_hint)) },
                        singleLine = true,
                        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                        keyboardActions =
                            KeyboardActions(onSearch = {
                                // The keyboard goes, so the results show (#510). An empty query submits
                                // nothing, so the keyboard stays for typing.
                                if (state.query.isNotBlank()) {
                                    onSubmit()
                                    keyboard?.hide()
                                    focusManager.clearFocus()
                                }
                            }),
                        colors =
                            TextFieldDefaults.colors(
                                focusedContainerColor = Color.Transparent,
                                unfocusedContainerColor = Color.Transparent,
                            ),
                        modifier = Modifier.fillMaxWidth().focusRequester(focus),
                    )
                },
            )
        },
    ) { padding ->
        // Above the keyboard, so "No results" centres in the space that's visible (#397). The Scaffold's
        // padding already holds the navigation bar, so it's consumed first and not counted twice.
        Column(
            Modifier
                .fillMaxSize()
                .padding(padding)
                .consumeWindowInsets(padding)
                .imePadding(),
        ) {
            SearchChips(
                filters = state.filters,
                actions =
                    chips.copy(onFrom = {
                        chips.onFrom()
                        focus.requestFocus()
                    }),
            )
            if (state.searchingServer) LinearProgressIndicator(Modifier.fillMaxWidth())
            val results = state.results
            // Only for the query the results are for, so a date still being typed isn't called unreadable (#1406).
            val forTheseResults = state.resultsQuery == state.query.trim()
            val badDates = if (forTheseResults) state.filters.unreadableDates else emptyList()
            when {
                state.query.isBlank() -> RecentSearches(recent, onRecent, onClearRecent)
                state.failed && results.isNullOrEmpty() && state.drafts.isEmpty() -> {
                    SearchFailed(onRetry)
                    // The server may still find it when this phone couldn't be searched (#2052 review).
                    if (state.canSearchServer && !state.serverSearched && !state.searchingServer) {
                        Button(
                            onClick = {
                                onSearchServer()
                                keyboard?.hide()
                                focusManager.clearFocus()
                            },
                            modifier = Modifier.padding(horizontal = 16.dp),
                        ) { Text(stringResource(serverButton(state.everyAccount))) }
                    }
                }
                results == null -> Unit
                // Nothing found because a date wasn't read: say that, not "No results" (#1406).
                // The server can still be asked about the rest of the query.
                results.isEmpty() && state.drafts.isEmpty() && !state.searchingServer && badDates.isNotEmpty() -> {
                    DateNotUnderstood(badDates)
                    if (state.canSearchServer && !state.serverSearched) {
                        Button(
                            onClick = {
                                onSearchServer()
                                keyboard?.hide()
                                focusManager.clearFocus()
                            },
                            modifier = Modifier.padding(horizontal = 16.dp),
                        ) { Text(stringResource(serverButton(state.everyAccount))) }
                    }
                }
                results.isEmpty() && state.drafts.isEmpty() && !state.searchingServer -> {
                    Box(Modifier.fillMaxSize()) {
                        SearchNoResultsState(
                            serverSearched = state.serverSearched,
                            serverIncomplete = state.serverIncomplete,
                            canSearchServer = state.canSearchServer,
                            everyAccount = state.everyAccount,
                            unsearched = unsearchedText(state),
                            onSearchServer = {
                                onSearchServer()
                                keyboard?.hide()
                                focusManager.clearFocus()
                            },
                        )
                    }
                }
                else -> {
                    if (state.failed) SearchFailed(onRetry)
                    DateNotUnderstood(badDates)
                    val unsearchedLine = unsearchedText(state)
                    val offersServer = state.canSearchServer && !state.serverSearched
                    // The server searched only the newer messages (#2699): said under the messages found.
                    val olderUnsearched = state.serverSearched && state.serverIncomplete
                    Results(
                        results = results,
                        drafts = state.drafts,
                        everyAccount = state.everyAccount,
                        onOpenMessage = onOpenMessage,
                        onOpenDraft = onOpenDraft,
                        accounts = chips.accounts,
                        openMessageIds = openMessageIds,
                        // Only for the query the results are for: a page of the last one isn't read (#2135).
                        more =
                            when {
                                !forTheseResults -> MoreResults.NONE
                                state.moreFailed -> MoreResults.FAILED
                                state.loadingMore -> MoreResults.LOADING
                                state.moreResults -> MoreResults.MORE
                                else -> MoreResults.NONE
                            },
                        onLoadMore = onLoadMore,
                        onShown = onShown,
                        onRetryMore = onRetryMore,
                        // Drafts but no messages: still say so, and still offer the server (#1300 self-review).
                        noMessages =
                            if (results.isEmpty() && !state.searchingServer) {
                                {
                                    NoMessagesFound(
                                        state = state,
                                        datesUnread = badDates.isNotEmpty(),
                                        onSearchServer = {
                                            onSearchServer()
                                            keyboard?.hide()
                                            focusManager.clearFocus()
                                        },
                                    )
                                }
                            } else {
                                null
                            },
                        // What wasn't searched, under the messages found (#2052); without messages,
                        // NoMessagesFound says it. Search the server stays offered even when every message's
                        // text was searched, as the search key no longer asks the server then (#2052 self-review).
                        unsearched =
                            if (results.isNotEmpty() && (unsearchedLine != null || offersServer || olderUnsearched)) {
                                {
                                    UnsearchedLine(
                                        line = unsearchedLine,
                                        state = state,
                                        onSearchServer = {
                                            onSearchServer()
                                            keyboard?.hide()
                                            focusManager.clearFocus()
                                        },
                                    )
                                }
                            } else {
                                null
                            },
                    )
                }
            }
        }
    }
}

/**
 * "Text of N messages hasn't been searched on this phone yet." for the results shown (#2052), with "Getting their text now."
 * while the background download is getting it, and for the text dropped for the budget "Text of M older messages
 * isn't searched on this phone, to save space." (#2890), which no download brings: each part only when it counts a
 * message, so none is counted twice. Null when every message found was searched by its text.
 */
@Composable
internal fun unsearchedText(state: SearchState): String? {
    if (state.unsearched <= 0 || state.resultsQuery != state.query.trim()) return null
    val dropped = state.dropped.coerceIn(0, state.unsearched)
    val toCome = state.unsearched - dropped
    val plural = if (state.indexing) R.plurals.search_unsearched_text_indexing else R.plurals.search_unsearched_text
    val toComeLine = if (toCome > 0) pluralStringResource(plural, toCome, toCome) else null
    val droppedLine = if (dropped > 0) pluralStringResource(R.plurals.search_dropped_text, dropped, dropped) else null
    return when {
        toComeLine != null && droppedLine != null ->
            stringResource(R.string.search_unsearched_and_dropped, toComeLine, droppedLine)
        else -> toComeLine ?: droppedLine
    }
}

/** What [SearchViewModel] read for the line under the results (#2052, #2890): see [SearchState.unsearched]. */
internal data class UnsearchedHint(
    val count: Int,
    val dropped: Int,
    val indexing: Boolean,
)

/**
 * Under the messages found (#2052): [line], when not null, says how many messages weren't searched by their text, so
 * a missing match isn't a silent one (P1). An IMAP folder offers Search the server while it wasn't asked, with or
 * without the line, as the search key asks it by itself only when nothing was found; the Unified Inbox
 * says to open one account's folder; a JMAP or local account says nothing of a server. Plain text in a polite live
 * region, as it can appear after the typing pause (P8).
 */
@Composable
private fun UnsearchedLine(
    line: String?,
    state: SearchState,
    onSearchServer: () -> Unit,
) {
    Column(
        Modifier
            .fillMaxWidth()
            .padding(horizontal = 16.dp, vertical = 16.dp)
            .testTag("search-unsearched"),
    ) {
        if (line != null) {
            Text(
                onlyDownloaded(line, everyAccount = state.everyAccount && !state.canSearchServer),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite }.padding(bottom = 12.dp),
            )
        }
        if (state.serverSearched && state.serverIncomplete) {
            OlderUnsearched(state.everyAccount, Modifier.padding(bottom = 12.dp))
        }
        if (state.canSearchServer && !state.serverSearched) {
            Button(onClick = onSearchServer) {
                Text(stringResource(serverButton(state.everyAccount)))
            }
        }
    }
}

/**
 * The server searched only the folder's newer messages (#2699): said, so a match older than that isn't missing
 * silently (P1, P8). Plain text in a polite live region, as it appears when the server's answer comes.
 */
@Composable
private fun OlderUnsearched(
    everyAccount: Boolean,
    modifier: Modifier = Modifier,
) {
    Text(
        stringResource(olderUnsearched(everyAccount)),
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = modifier.semantics { liveRegion = LiveRegionMode.Polite }.testTag("search-older-unsearched"),
    )
}

@Composable
private fun RecentSearches(
    recent: List<String>,
    onRecent: (String) -> Unit,
    onClear: () -> Unit,
) {
    if (recent.isEmpty()) return
    LazyColumn {
        item {
            ListItem(
                trailingContent = {
                    TextButton(onClick = onClear) { Text(stringResource(R.string.search_clear_recent)) }
                },
            ) {
                Text(stringResource(R.string.search_recent), style = MaterialTheme.typography.titleSmall)
            }
        }
        items(recent) { query ->
            ListItem(
                leadingContent = { Icon(painterResource(R.drawable.ic_mc_search), contentDescription = null) },
                modifier = Modifier.clickable(role = Role.Button) { onRecent(query) },
            ) {
                Text(query)
            }
        }
    }
}

/** The matching drafts saved on this device under their heading (#1300), then the matching messages. */
@Composable
private fun Results(
    results: List<MessageSummary>,
    drafts: List<DraftSearchResult>,
    everyAccount: Boolean,
    onOpenMessage: (Long) -> Unit,
    onOpenDraft: (Long) -> Unit,
    /** Every account, to name a result's account when search spans them all (#1420). */
    accounts: List<AccountSummary>,
    openMessageIds: Set<Long> = emptySet(),
    noMessages: (@Composable () -> Unit)? = null,
    /**
     * What wasn't searched by its text, with Search the server (#2052): under the messages, or above them while
     * more pages follow, as nearing the end reads the next page and would keep it out of reach (#2135 review).
     */
    unsearched: (@Composable () -> Unit)? = null,
    /** Whether more results follow the messages (#2135). */
    more: MoreResults = MoreResults.NONE,
    onLoadMore: () -> Unit = {},
    onShown: (Int) -> Unit = {},
    onRetryMore: () -> Unit = {},
) {
    val locale = LocalConfiguration.current.locales[0]
    val accountLabels = remember(accounts) { accountLabels(accounts) }
    val now = remember { ZonedDateTime.now() }
    val listState = rememberLazyListState()
    val loadMore by rememberUpdatedState(onLoadMore)
    val nearEnd by remember(listState) {
        derivedStateOf {
            val info = listState.layoutInfo
            val last = info.visibleItemsInfo.lastOrNull()?.index ?: return@derivedStateOf false
            last >= info.totalItemsCount - 1 - SearchViewModel.LOAD_MORE_THRESHOLD
        }
    }
    // What is on screen bounds what a refresh reads again (#2176).
    val shown by rememberUpdatedState(onShown)
    LaunchedEffect(listState) {
        // Nothing is reported while the list has no laid-out rows (first frame, rebuild): that is not "at the top".
        snapshotFlow { listState.layoutInfo.visibleItemsInfo.lastOrNull() }
            .filterNotNull()
            .collect { shown(it.index) }
    }
    // Asks again after each page arrives, in case the new end is still on screen.
    LaunchedEffect(nearEnd, results.size, more) {
        if (nearEnd && more == MoreResults.MORE) loadMore()
    }
    val unsearchedFirst = more != MoreResults.NONE
    LazyColumn(Modifier.fillMaxSize(), state = listState, flingBehavior = tapThroughFling()) {
        if (unsearched != null && unsearchedFirst) item(key = "unsearched") { unsearched() }
        if (drafts.isNotEmpty()) {
            item(key = "drafts-heading") {
                Text(
                    stringResource(R.string.local_drafts_title),
                    style = MaterialTheme.typography.titleSmall,
                    color = MaterialTheme.colorScheme.primary,
                    modifier =
                        Modifier
                            .padding(start = 16.dp, end = 16.dp, top = 16.dp, bottom = 4.dp)
                            .semantics { heading() },
                )
            }
            items(drafts, key = { "draft-${it.draft.id}" }) { found ->
                // The all-accounts search says whose draft it is (P5).
                // Named as a message's account is, by the account list (#1740 self-review).
                val account = accountLabels[found.accountId] ?: found.accountEmail
                DraftRow(found.draft, account = account.takeIf { everyAccount }) {
                    onOpenDraft(found.draft.id)
                }
                HorizontalDivider(Modifier.padding(start = 24.dp), color = MaterialTheme.colorScheme.outlineVariant)
            }
        }
        items(results, key = { it.id }) { message ->
            MessageRow(
                message = message,
                now = now,
                locale = locale,
                modifier = Modifier.clickable { onOpenMessage(message.id) },
                accountLabel = accountLabels[message.accountId],
                current = message.id in openMessageIds,
            )
            HorizontalDivider(Modifier.padding(start = 24.dp), color = MaterialTheme.colorScheme.outlineVariant)
        }
        when (more) {
            MoreResults.LOADING -> item(key = "loading-more") { LoadingMore() }
            MoreResults.FAILED -> item(key = "more-failed") { MoreFailed(onRetryMore) }
            MoreResults.MORE, MoreResults.NONE -> Unit
        }
        if (noMessages != null) item(key = "no-messages") { noMessages() }
        if (unsearched != null && !unsearchedFirst) item(key = "unsearched") { unsearched() }
    }
}

/** What ends the list of results (#2135): nothing more, more to read, a page being read, or one that failed. */
internal enum class MoreResults { NONE, MORE, LOADING, FAILED }

/** The next page of results being read (#2135), at the end of the list. */
@Composable
private fun LoadingMore() {
    val described = stringResource(R.string.search_loading_more)
    Box(Modifier.fillMaxWidth().padding(16.dp), contentAlignment = Alignment.Center) {
        CircularProgressIndicator(Modifier.size(24.dp).semantics { contentDescription = described })
    }
}

/** The next page of results couldn't be read (#2135): said, with Try again; the results above stay. */
@Composable
private fun MoreFailed(onRetry: () -> Unit) {
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(stringResource(R.string.search_more_failed))
        TextButton(onClick = onRetry) { Text(stringResource(R.string.message_list_retry)) }
    }
}

/**
 * Under the drafts a search found, when no message matched (#1300 self-review): what [SearchNoResultsState] says
 * without drafts, as a list item, with Search the server while it can still be asked. When a date wasn't read, the
 * note above already says why, so only the button shows.
 */
@Composable
private fun NoMessagesFound(
    state: SearchState,
    datesUnread: Boolean,
    onSearchServer: () -> Unit,
) {
    Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 24.dp)) {
        // While the messages couldn't be read, "no messages match" would be untrue (#1740 review); the server can
        // still be asked.
        if (!datesUnread && !state.failed) {
            Text(
                stringResource(
                    if (state.serverSearched && state.serverIncomplete) {
                        if (state.everyAccount) {
                            R.string.search_no_messages_inboxes_newer
                        } else {
                            R.string.search_no_messages_newer
                        }
                    } else if (state.serverSearched && state.everyAccount) {
                        R.string.search_no_messages_every_inbox
                    } else if (state.serverSearched) {
                        R.string.search_no_messages_anywhere
                    } else {
                        R.string.search_no_messages_on_phone
                    },
                ),
                style = MaterialTheme.typography.titleSmall,
            )
            if (state.serverSearched && state.serverIncomplete) {
                OlderUnsearched(state.everyAccount, Modifier.padding(top = 4.dp))
            }
            if (!state.serverSearched) {
                Text(
                    onlyDownloaded(
                        unsearched = unsearchedText(state),
                        everyAccount = state.everyAccount && !state.canSearchServer,
                    ),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(top = 4.dp),
                )
            }
        }
        if (state.canSearchServer && !state.serverSearched) {
            Button(onClick = onSearchServer, modifier = Modifier.padding(top = 12.dp)) {
                Text(stringResource(serverButton(state.everyAccount)))
            }
        }
    }
}

/** Filter chips under the search field (M4-21). Each one edits the query text, so typed filters show here too. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SearchChips(
    filters: SearchFilters,
    actions: SearchChipActions,
) {
    var pickingDates by remember { mutableStateOf(false) }
    var pickingAccount by remember { mutableStateOf(false) }
    var pickingLabel by remember { mutableStateOf(false) }
    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier =
            Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = 16.dp, vertical = 4.dp)
                .testTag("search-chips"),
    ) {
        // Each value gets its own isolate, so a right-to-left first value can't reorder the others.
        val from = filters.from.joinToString(", ") { isolate(it) }
        FilterChip(
            selected = from.isNotEmpty(),
            onClick = actions.onFrom,
            label = {
                Text(
                    if (from.isEmpty()) {
                        stringResource(R.string.search_chip_from)
                    } else {
                        stringResource(R.string.search_chip_from_value, from)
                    },
                    maxLines = 1,
                )
            },
            modifier = Modifier.testTag("chip-from"),
        )
        FlagChip(R.string.search_chip_attachment, filters.hasAttachment, "chip-attachment") {
            actions.onFlag(SearchFlag.HAS_ATTACHMENT, it)
        }
        FlagChip(R.string.search_chip_unread, filters.unread, "chip-unread") { actions.onFlag(SearchFlag.UNREAD, it) }
        FlagChip(
            R.string.search_chip_flagged,
            filters.flagged,
            "chip-flagged",
        ) { actions.onFlag(SearchFlag.FLAGGED, it) }
        val dated = filters.afterDay != null || filters.beforeDay != null
        FilterChip(
            selected = dated,
            onClick = { pickingDates = true },
            label = {
                Text(
                    if (dated) dateRangeLabel(filters) else stringResource(R.string.search_chip_date),
                    maxLines = 1,
                )
            },
            modifier = Modifier.testTag("chip-date"),
        )
        // Colour flags (#262): `label:` in the query.
        val colours = chosenColours(filters)
        Box {
            val (name, count) = colourChipText(filters)
            val shown = if (count != null) stringResource(name, count) else stringResource(name)
            // The dots tell the colours by hue alone, and "Colours: 2" doesn't name them, so TalkBack hears
            // the chip's text and then every name (#1126, P8). Its text first, so Voice Access still finds it
            // by what it shows (label in name). One colour's text is already its name.
            val names = colourFlagNames(colours, LocalResources.current)
            val describedText = stringResource(R.string.search_chip_colours_described, shown, names)
            val described = describedText.takeIf { colours.size > 1 }
            FilterChip(
                selected = colours.isNotEmpty() || filters.label != null,
                onClick = { pickingLabel = true },
                // A dot per chosen colour (#1126); there are only five, so all of them always show.
                leadingIcon =
                    colours.takeIf { it.isNotEmpty() }?.let { chosen ->
                        { ColourFlagDots(chosen, max = ColourFlag.entries.size) }
                    },
                label = { Text(shown, maxLines = 1) },
                modifier =
                    Modifier
                        .testTag("chip-colour")
                        .then(described?.let { Modifier.semantics { contentDescription = it } } ?: Modifier),
            )
            DropdownMenu(expanded = pickingLabel, onDismissRequest = { pickingLabel = false }) {
                // A check and the selected state mark the chosen items, not the dots' hue alone (#1780, P8). With a
                // count but no colours known, nothing can be marked, and "Any colour" would be wrong.
                val anyColour = colours.isEmpty() && filters.label == null && filters.labelCount == 0u
                ChoiceMenuItem(
                    chosen = anyColour,
                    text = { Text(stringResource(R.string.search_chip_any_colour)) },
                    onClick = {
                        pickingLabel = false
                        actions.onLabel(null)
                    },
                )
                ColourFlag.entries.forEach { flag ->
                    ChoiceMenuItem(
                        chosen = flag in colours,
                        leadingIcon = { ColourFlagDots(listOf(flag)) },
                        text = { Text(stringResource(colourFlagName(flag))) },
                        onClick = {
                            pickingLabel = false
                            actions.onLabel(flag)
                        },
                    )
                }
            }
        }
        if (actions.accounts.size > 1) {
            val chosen = filters.account
            Box {
                FilterChip(
                    selected = chosen != null,
                    onClick = { pickingAccount = true },
                    label = {
                        Text(
                            chosen ?: stringResource(R.string.search_chip_account),
                            maxLines = 1,
                            // The chosen account is an address, always LTR (#1449).
                            style = if (chosen != null) ltrDirection() else LocalTextStyle.current,
                        )
                    },
                    modifier = Modifier.testTag("chip-account"),
                )
                DropdownMenu(expanded = pickingAccount, onDismissRequest = { pickingAccount = false }) {
                    val searched = searchedAccount(actions.accounts, chosen)
                    ChoiceMenuItem(
                        chosen = chosen == null,
                        text = { Text(stringResource(R.string.search_chip_all_accounts)) },
                        onClick = {
                            pickingAccount = false
                            actions.onAccount(null)
                        },
                    )
                    actions.accounts.forEach { account ->
                        ChoiceMenuItem(
                            chosen = account.id == searched?.id,
                            leadingIcon = { AccountDot(account.color.toInt()) },
                            text = { AddressText(account.email) },
                            onClick = {
                                pickingAccount = false
                                actions.onAccount(account.email)
                            },
                        )
                    }
                }
            }
        }
    }
    if (pickingDates) {
        DateRangeDialog(
            filters = filters,
            onDismiss = { pickingDates = false },
            onChoose = { after, before ->
                pickingDates = false
                actions.onDates(after, before)
            },
        )
    }
}

/**
 * The one account an `account:` [query] searches, to tick in the Account chip's menu (#1780). Both searches keep
 * every account whose address or name contains the query, but they fold case differently: the local store uses
 * SQLite's `lower`, which folds ASCII letters only (`repo/search.rs`), and "Search server" folds all of Unicode
 * (`sync/search.rs`). So this ticks an account only when both foldings pick that same one account: "ÉMILE" finds
 * "émile" on the server but not in the store, and a tick there would be wrong for one of them. A query that matches
 * several accounts, or none, ticks none: a tick on one would hide the others it also searches.
 *
 * [AccountSummary]'s name is the shown one; both searches also match the raw stored name, which differs only for
 * names saved before #1775 (#3151).
 */
internal fun searchedAccount(
    accounts: List<AccountSummary>,
    query: String?,
): AccountSummary? {
    if (query == null) return null
    val local = onlyMatch(accounts, query) { it.asciiLowercase() }
    val server = onlyMatch(accounts, query) { it.lowercase() }
    return local?.takeIf { it == server }
}

private fun onlyMatch(
    accounts: List<AccountSummary>,
    query: String,
    fold: (String) -> String,
): AccountSummary? {
    val q = fold(query)
    return accounts.filter { q in fold(it.email) || q in fold(it.displayName) }.singleOrNull()
}

/** Lower case for A to Z only, as SQLite's `lower` without ICU. */
private fun String.asciiLowercase(): String =
    String(
        CharArray(length) { i ->
            this[i].let {
                if (it in
                    'A'..'Z'
                ) {
                    it + ('a' - 'A')
                } else {
                    it
                }
            }
        },
    )

/**
 * A chip menu's item that may be the current choice (#1780): a check at the row's end, in the menu's own content
 * colour so it isn't told by colour, and the selected state, which TalkBack reads as "<name>, selected".
 */
@Composable
private fun ChoiceMenuItem(
    chosen: Boolean,
    text: @Composable () -> Unit,
    onClick: () -> Unit,
    leadingIcon: (@Composable () -> Unit)? = null,
) {
    DropdownMenuItem(
        text = text,
        onClick = onClick,
        leadingIcon = leadingIcon,
        trailingIcon =
            if (chosen) {
                { Icon(painterResource(R.drawable.ic_mc_check), null, Modifier.testTag(MENU_CHECK)) }
            } else {
                null
            },
        modifier = Modifier.semantics { selected = chosen },
    )
}

@Composable
private fun FlagChip(
    label: Int,
    selected: Boolean,
    tag: String,
    onChange: (Boolean) -> Unit,
) {
    FilterChip(
        selected = selected,
        onClick = { onChange(!selected) },
        label = { Text(stringResource(label), maxLines = 1) },
        modifier = Modifier.testTag(tag),
    )
}

/** The chosen days, e.g. "1 Nov 2026 - 30 Nov 2026" (the query's `before:` day is the one after). */
@Composable
private fun dateRangeLabel(filters: SearchFilters): String {
    val format = remember { DateTimeFormatter.ofLocalizedDate(FormatStyle.MEDIUM) }
    val start = filters.afterDay?.let { LocalDate.ofEpochDay(it).format(format) }
    val end = filters.beforeDay?.let { LocalDate.ofEpochDay(it - 1).format(format) }
    return when {
        start != null && end != null -> stringResource(R.string.search_chip_date_range, start, end)
        start != null -> stringResource(R.string.search_chip_date_from, start)
        else -> stringResource(R.string.search_chip_date_until, end.orEmpty())
    }
}

private const val MILLIS_PER_DAY = 86_400_000L

/** The check a chip menu draws on its chosen items (#1780), for tests. */
internal const val MENU_CHECK = "menu-check"

/** Picks the first and last day to search; "Clear" removes the dates. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun DateRangeDialog(
    filters: SearchFilters,
    onDismiss: () -> Unit,
    onChoose: (Long?, Long?) -> Unit,
) {
    val picker =
        rememberDateRangePickerState(
            initialSelectedStartDateMillis = filters.afterDay?.let { it * MILLIS_PER_DAY },
            initialSelectedEndDateMillis = filters.beforeDay?.let { (it - 1) * MILLIS_PER_DAY },
        )
    DatePickerDialog(
        onDismissRequest = onDismiss,
        confirmButton = {
            TextButton(
                enabled = picker.selectedStartDateMillis != null,
                onClick = {
                    // Picker dates are midnight UTC; the last day is included, so search before the day after it.
                    val start = picker.selectedStartDateMillis?.let { Math.floorDiv(it, MILLIS_PER_DAY) }
                    val end =
                        (picker.selectedEndDateMillis ?: picker.selectedStartDateMillis)?.let {
                            Math.floorDiv(it, MILLIS_PER_DAY) +
                                1
                        }
                    onChoose(start, end)
                },
            ) { Text(stringResource(R.string.search_date_ok)) }
        },
        dismissButton = {
            Row {
                if (filters.afterDay != null || filters.beforeDay != null) {
                    TextButton(onClick = { onChoose(null, null) }) { Text(stringResource(R.string.search_date_clear)) }
                }
                TextButton(onClick = onDismiss) { Text(stringResource(R.string.search_date_cancel)) }
            }
        },
    ) {
        DateRangePicker(
            state = picker,
            title = {
                Text(
                    stringResource(R.string.search_date_title),
                    modifier = Modifier.padding(start = 24.dp, top = 16.dp),
                )
            },
            modifier = Modifier.weight(1f),
        )
    }
}

/** "Search didn't work" with Try again (#792): never "no results" for a search that failed. */
@Composable
private fun SearchFailed(onRetry: () -> Unit) {
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(stringResource(R.string.search_failed))
        TextButton(onClick = onRetry) { Text(stringResource(R.string.message_list_retry)) }
    }
}

/**
 * One line for each `after:` or `before:` date the core couldn't read (#1406), so the search for it as a word isn't
 * mistaken for a date filter. Plain text in a polite live region, so TalkBack says it when it appears after the
 * typing pause. Each date is bidi-isolated, so right-to-left letters in it can't reorder the sentence. Nothing for
 * no [dates].
 */
@Composable
internal fun DateNotUnderstood(dates: List<String>) {
    if (dates.isEmpty()) return
    Column(
        Modifier
            .fillMaxWidth()
            .padding(horizontal = 16.dp, vertical = 12.dp)
            .semantics { liveRegion = LiveRegionMode.Polite },
    ) {
        for (date in dates) {
            Text(
                stringResource(R.string.search_date_not_understood, isolate(date)),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/** "Older ones weren't searched" (#2699), for one folder's server or, from All inboxes, the Inboxes' (#3049). */
private fun olderUnsearched(everyAccount: Boolean) =
    if (everyAccount) R.string.search_servers_older_unsearched else R.string.search_server_older_unsearched

/** Search the server, or from All inboxes, which asks each account's (#1573), Search the servers. */
private fun serverButton(everyAccount: Boolean) =
    if (everyAccount) R.string.search_the_servers else R.string.search_the_server

/**
 * Nothing found (#1339), said honestly: before the server is asked, only downloaded messages were searched by
 * their text, so it offers to search the server ([onSearchServer]) where there is one to ask ([canSearchServer]);
 * from the Unified Inbox ([everyAccount]), which asks no server, it says to open one account's folder. Only after
 * the server was asked and answered is it "no matches", with the spelling hint; when its answer covers only the
 * newer messages ([serverIncomplete], #2699; from All inboxes, any Inbox's, #3049), it says older ones weren't
 * searched instead.
 */
@Composable
internal fun SearchNoResultsState(
    serverSearched: Boolean,
    canSearchServer: Boolean,
    onSearchServer: () -> Unit,
    everyAccount: Boolean = false,
    serverIncomplete: Boolean = false,
    /** "Text of N messages hasn't been searched…" (#2052), said instead of "Only messages downloaded…"; or null. */
    unsearched: String? = null,
    modifier: Modifier = Modifier,
) {
    when {
        serverSearched && serverIncomplete -> {
            NoResultsState(
                title =
                    stringResource(
                        if (everyAccount) {
                            R.string.search_no_matches_inboxes_newer
                        } else {
                            R.string.search_no_matches_newer
                        },
                    ),
                body = stringResource(olderUnsearched(everyAccount)),
                modifier = modifier,
            )
        }
        serverSearched -> {
            NoResultsState(
                title =
                    stringResource(
                        if (everyAccount) {
                            R.string.search_no_matches_every_inbox
                        } else {
                            R.string.search_no_matches_anywhere
                        },
                    ),
                body = stringResource(R.string.no_results_body),
                modifier = modifier,
            )
        }
        canSearchServer -> {
            NoResultsState(
                title = stringResource(R.string.search_no_results_on_phone),
                body = onlyDownloaded(unsearched, everyAccount = false),
                modifier = modifier,
                action = { Button(onClick = onSearchServer) { Text(stringResource(serverButton(everyAccount))) } },
            )
        }
        // A JMAP or local account's folder: nothing more to offer (#1339 review).
        !everyAccount -> {
            NoResultsState(
                title = stringResource(R.string.search_no_results_on_phone),
                body = onlyDownloaded(unsearched, everyAccount = false),
                modifier = modifier,
            )
        }
        else -> {
            NoResultsState(
                title = stringResource(R.string.search_no_results_on_phone),
                body = onlyDownloaded(unsearched, everyAccount = true),
                modifier = modifier,
            )
        }
    }
}

/**
 * What a search before the server was asked covered (#1339): [unsearched], the count of messages whose text wasn't
 * searched (#2052), when there is one; otherwise that only downloaded messages are searched by their text. From the
 * Unified Inbox ([everyAccount]) it adds how to search a server.
 */
@Composable
private fun onlyDownloaded(
    unsearched: String?,
    everyAccount: Boolean,
): String =
    when {
        unsearched == null && everyAccount -> stringResource(R.string.search_only_downloaded_every_account)
        unsearched == null -> stringResource(R.string.search_only_downloaded)
        everyAccount -> stringResource(R.string.search_unsearched_every_account, unsearched)
        else -> unsearched
    }

/**
 * The colours the query chooses, in query order (#1126). [SearchFilters.labels] lists them all; should a
 * caller have filled only [SearchFilters.label], it stands in when it is the only one (one dot for several
 * would mislead, #1117 review).
 */
internal fun chosenColours(filters: SearchFilters): List<ColourFlag> =
    filters.labels.ifEmpty {
        listOfNotNull(filters.label?.takeIf { filters.labelCount <= 1u })
    }

/**
 * The Colour chip's text (#1059): the colour's name for one, "Colours: N" for several (picking from
 * the menu replaces them all), or "Colour" for none. The string and, for several, the count.
 */
internal fun colourChipText(filters: SearchFilters): Pair<Int, Int?> {
    // The text names exactly the colours the dots show (#1126 self-review, #1778 review). Only with none listed
    // does the core's count stand in, with no dots. Capped, so a count past Int's range stays a count.
    val colours = chosenColours(filters)
    val count =
        if (colours.isNotEmpty()) colours.size else minOf(filters.labelCount, Int.MAX_VALUE.toUInt()).toInt()
    return when {
        count > 1 -> R.string.search_chip_colours to count
        colours.size == 1 -> colourFlagName(colours.single()) to null
        else -> R.string.search_chip_colour to null
    }
}
