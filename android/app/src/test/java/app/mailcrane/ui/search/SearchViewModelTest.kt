package app.mailcrane.ui.search

import app.mailcrane.core.ColourFlag
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.DraftSearchResult
import app.mailcrane.core.DraftSummary
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.MessageAction
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.NO_FILTERS
import app.mailcrane.core.Priority
import app.mailcrane.core.SearchFilters
import app.mailcrane.core.SearchFlag
import app.mailcrane.core.SearchInbox
import app.mailcrane.core.ServerSearchResult
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.UNIFIED_FOLDER_ID
import app.mailcrane.settings.FakeAppSettings
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.test.TestCoroutineScheduler
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

private fun summary(
    id: Long,
    date: Long = 1_000,
) = MessageSummary(
    id,
    "Ana",
    "ana@example.org",
    "Subject $id",
    "",
    date,
    false,
    false,
    false,
    priority = Priority.NORMAL,
)

private fun draft(
    id: Long,
    account: Long = 1,
) = DraftSearchResult(
    DraftSummary(id, "bob@example.net", "Lunch plans", "", 0, false, false),
    account,
    "ana@example.org",
)

private class FakeSearch : MailboxCore {
    // A buffer, so tryEmit succeeds while the view model collects (#1026).
    override val events = MutableSharedFlow<CoreEvent>(extraBufferCapacity = 8)
    var local = mapOf<String, List<MessageSummary>>()
    var afterServer = mapOf<String, List<MessageSummary>>()
    var serverFailure: SyncErrorKind? = null

    /** When set, searching this device's mail fails (#792). */
    var localFailure: SyncErrorKind? = null
    var serverAsked = 0
    var serverDone = false

    override suspend fun searchMessages(
        accountId: Long,
        folderId: Long?,
        query: String,
        limit: Int,
        offset: Int,
    ): List<MessageSummary> {
        localFailure?.let { throw SyncFailure.Failed(it) }
        if (serverDone) afterServerGate?.await()
        return page(offset, limit) { (if (serverDone) afterServer[query] else null) ?: local[query].orEmpty() }
    }

    /** The offset of every page of this device's results read, in order (#2135). */
    val pagesRead = mutableListOf<Int>()

    /** When set, a page after the first waits for it (#2135). */
    var pageGate: CompletableDeferred<Unit>? = null

    /** When set, the first page waits for it (#2135 self-review). */
    var firstPageGate: CompletableDeferred<Unit>? = null

    /** When set, the first page fails (#2135 self-review). */
    var firstPageFails = false

    /** When set, a page after the first fails (#2135). */
    var laterPagesFail = false

    /** Rows [offset] to [offset] + [limit] of [rows], as the core pages them (#2135). */
    private suspend fun page(
        offset: Int,
        limit: Int,
        rows: () -> List<MessageSummary>,
    ): List<MessageSummary> {
        pagesRead += offset
        if (offset == 0) firstPageGate?.await()
        if (offset == 0 && firstPageFails) throw SyncFailure.Failed(SyncErrorKind.STORAGE)
        if (offset > 0) {
            pageGate?.await()
            if (laterPagesFail) throw SyncFailure.Failed(SyncErrorKind.STORAGE)
        }
        return rows().drop(offset).take(limit)
    }

    /** When set, this device's search waits for it once the server has answered (#1390 review). */
    var afterServerGate: CompletableDeferred<Unit>? = null

    /** When set, the check whether a folder has a server to ask waits for it (#1390 review). */
    var checkGate: CompletableDeferred<Unit>? = null

    /** The server's matches per query (#1339); without one, the ones it stored ([afterServer]). */
    var server = mapOf<String, List<MessageSummary>>()

    /** Server matches a sync removed since: no longer stored. */
    var gone = setOf<Long>()

    /** When set, the server answers only once this completes. */
    var serverGate: CompletableDeferred<Unit>? = null
    private val stored = mutableMapOf<Long, MessageSummary>()

    override suspend fun searchServer(
        folderId: Long,
        query: String,
    ): ServerSearchResult {
        serverAsked++
        foldersAsked += folderId
        inFlight++
        mostInFlight = maxOf(mostInFlight, inFlight)
        try {
            serverGate?.await()
            folderGates[folderId]?.await()
            serverFailure?.let { throw SyncFailure.Failed(it) }
            if (folderId in failingFolders) throw SyncFailure.Failed(SyncErrorKind.NETWORK)
        } finally {
            inFlight--
        }
        serverDone = true
        val inbox = inboxes.firstOrNull { it.folderId == folderId }
        val matches =
            if (inbox != null) {
                inboxServer[folderId]?.get(query).orEmpty()
            } else {
                server[query] ?: afterServer[query].orEmpty()
            }
        matches.forEach {
            stored[it.id] = it
            if (inbox != null) storedIn[it.id] = inbox.accountId
        }
        val folderAsked = notAskedFolders.isEmpty() || folderId !in notAskedFolders
        return ServerSearchResult(
            asked && folderAsked,
            matches.size.toUInt(),
            matches,
            incomplete || folderId in incompleteFolders,
        )
    }

    /** Each account's Inbox, from All inboxes (#1573). */
    var inboxes = listOf<SearchInbox>()

    /** Reading the Inboxes fails (#1573 review): the database busy for a moment. */
    var inboxesFail = false

    override suspend fun searchInboxes(): List<SearchInbox> {
        if (inboxesFail) throw SyncFailure.Failed(SyncErrorKind.STORAGE)
        return inboxes
    }

    /** Each Inbox's server matches per query (#1573), stored for the Inbox's account. */
    var inboxServer = mapOf<Long, Map<String, List<MessageSummary>>>()

    /** The account each server match was stored in (#1573). */
    private val storedIn = mutableMapOf<Long, Long>()

    /** Folders whose server search fails, offline (#1573). */
    var failingFolders = setOf<Long>()

    /** Folders whose server searched only their newer messages (#3049). */
    var incompleteFolders = setOf<Long>()

    /** Folders whose server answers it wasn't asked (#1573). */
    var notAskedFolders = setOf<Long>()

    /** Folders the server search would never ask (#1573 review): left out by account: or in:, or a local account. */
    var leftOutByQuery = setOf<Long>()

    override suspend fun searchServerWouldAsk(
        query: String,
        folderId: Long,
    ) = folderId !in leftOutByQuery

    /** When set, that folder's server answers only once its gate completes (#1573). */
    var folderGates = mapOf<Long, CompletableDeferred<Unit>>()

    /** Server searches asked and not yet answered, and the most at once (#1573). */
    private var inFlight = 0
    var mostInFlight = 0

    var everyAccountMatchesRead = 0

    /** When set, reading every account's server matches again fails (#1573 self-review). */
    var everyAccountMatchesFail = false

    override suspend fun searchMatchesNowEveryAccount(
        query: String,
        messageIds: List<Long>,
        shownIds: List<Long>,
    ): List<MessageSummary> {
        everyAccountMatchesRead++
        if (everyAccountMatchesFail) throw SyncFailure.Failed(SyncErrorKind.BUSY)
        return messageIds
            .filter { it !in gone && it !in filteredOut && copyOf[it] !in shownIds }
            .mapNotNull { id -> stored[id]?.copy(accountId = storedIn[id] ?: 0L) }
            .sortedWith(compareByDescending<MessageSummary> { it.date }.thenByDescending { it.id })
    }

    /** Whether the server searched only the folder's newer messages (#2699). */
    var incomplete = false

    /** Whether the server was asked: false for a query it can't search or that leaves the folder out (#1339 review). */
    var asked = true

    /** An IMAP account's folder; false for a JMAP or local account (#1339 review). */
    var imap = true

    /** When set, only these folders have a server to ask (#1390); otherwise [imap] for every folder. */
    var imapFolders: Set<Long>? = null

    /** The folders the server search asked, in order (#1390). */
    val foldersAsked = mutableListOf<Long>()

    override suspend fun canSearchServer(folderId: Long): Boolean {
        checkGate?.await()
        return imapFolders?.contains(folderId) ?: imap
    }

    var matchesReadAgain = 0

    /** When set, the next read of the server's matches waits for it (#2135 self-review). */
    var matchesGate: CompletableDeferred<Unit>? = null

    /** Server matches the query's filters no longer keep (read with `is:unread`, say). */
    var filteredOut = setOf<Long>()

    /** A server match that is another copy of a local result: its id to that result's (#1339 review). */
    var copyOf = mapOf<Long, Long>()

    override suspend fun searchMatchesNow(
        accountId: Long,
        query: String,
        messageIds: List<Long>,
        shownIds: List<Long>,
    ): List<MessageSummary> {
        matchesReadAgain++
        matchesGate?.also { matchesGate = null }?.await()
        return messageIds
            .filter { it !in gone && it !in filteredOut && copyOf[it] !in shownIds }
            .mapNotNull { stored[it] }
    }

    override suspend fun listMessages(
        folderId: Long,
        offset: Int,
        limit: Int,
    ) = emptyList<MessageSummary>()

    override suspend fun syncFolder(folderId: Long) = Unit

    override suspend fun loadOlder(
        folderId: Long,
        count: Int,
    ) = 0

    override suspend fun refreshFolders(accountId: Long): Long? = null

    override suspend fun listFolders(accountId: Long) = emptyList<FolderSummary>()

    override suspend fun swipeAction(
        messageId: Long,
        action: MessageAction,
        undoable: Boolean,
    ) = Unit

    override suspend fun undoAction(messageId: Long) = false

    /** This device's drafts matching each query (#1300). */
    var drafts = mapOf<String, List<DraftSearchResult>>()

    /** When set, searching the drafts fails (#1300). */
    var draftFailure: SyncErrorKind? = null

    /** The account and shown ids each draft search was asked with. */
    val draftsAsked = mutableListOf<Pair<Long?, List<Long>>>()

    /** Each draft search waits for the next of these, while any are left: after this device's read (#3166). */
    val draftsGates = ArrayDeque<CompletableDeferred<Unit>>()

    override suspend fun searchDrafts(
        accountId: Long?,
        query: String,
        shownIds: List<Long>,
        limit: Int,
    ): List<DraftSearchResult> {
        draftsAsked += accountId to shownIds
        draftsGates.removeFirstOrNull()?.await()
        draftFailure?.let { throw SyncFailure.Failed(it) }
        return drafts[query].orEmpty()
    }

    /**
     * How many messages each query looked at without their text (#2052); [unsearchedOtherwise] for any other.
     * Not 0 by default, so the search key still asks the server when nothing is found here, as before #2052.
     */
    var unsearched = mapOf<String, Int>()
    var unsearchedOtherwise = 1

    /** When set, the count for one folder (the one the server is asked about); otherwise as for the account. */
    var unsearchedInFolder: Int? = null

    /** When set, each folder's unsearched count, 0 for one not in it (#1573 review). */
    var unsearchedPerFolder: Map<Long, Int>? = null

    /** The accounts the unsearched count was asked for: null for every account. */
    val unsearchedAsked = mutableListOf<Long?>()

    /** The network allows asking the server without a tap (#2052): false on a metered one under Unmetered only. */
    var mayAskServer = true

    /** The background download is indexing text now (#2052). */
    var indexing = false

    /** When set, [indexing] holds for these queries only: the run covers a folder with unsearched text for them (#2144). */
    var indexingQueries: Set<String>? = null

    /** The (account, query) pairs the indexing flag was asked for (#2144). */
    val indexingAsked = mutableListOf<Pair<Long?, String>>()

    /** When set, the count for one folder (asked before the search key asks the server) waits for it (#2052 review). */
    var folderCountGate: CompletableDeferred<Unit>? = null

    override suspend fun unsearchedTextCount(
        accountId: Long?,
        query: String,
        folderId: Long?,
    ): Int {
        unsearchedAsked += accountId
        if (folderId != null) folderCountGate?.await()
        if (folderId != null) unsearchedPerFolder?.let { return it[folderId] ?: 0 }
        if (folderId != null) unsearchedInFolder?.let { return it }
        return unsearched[query] ?: unsearchedOtherwise
    }

    /** The part of each query's [unsearched] count dropped for the budget (#2890); 0 for any other. */
    var dropped = mapOf<String, Int>()

    /** The (account, query) pairs the dropped count was asked for (#2890). */
    val droppedAsked = mutableListOf<Pair<Long?, String>>()

    override suspend fun droppedTextCount(
        accountId: Long?,
        query: String,
        folderId: Long?,
    ): Int {
        droppedAsked += accountId to query
        return dropped[query] ?: 0
    }

    override suspend fun searchMayAskServer() = mayAskServer

    override suspend fun indexingText(
        accountId: Long?,
        query: String,
    ): Boolean {
        indexingAsked += accountId to query
        return indexing && (indexingQueries?.contains(query) ?: true)
    }

    var everywhere = mapOf<String, List<MessageSummary>>()
    var everywhereAsked = 0

    override suspend fun searchAllAccounts(
        query: String,
        limit: Int,
        offset: Int,
    ): List<MessageSummary> {
        everywhereAsked++
        return page(offset, limit) { everywhere[query].orEmpty() }
    }

    // A tiny stand-in for the core's query editing: whole tokens only.
    private fun tokens(query: String) = query.split(" ").filter { it.isNotBlank() }

    override fun searchFilters(query: String): SearchFilters {
        val t = tokens(query)
        return NO_FILTERS.copy(
            from = t.filter { it.startsWith("from:") && it.length > 5 }.map { it.removePrefix("from:") },
            hasAttachment = "has:attachment" in t,
            unread = "is:unread" in t,
            flagged = "is:flagged" in t,
            account = t.lastOrNull { it.startsWith("account:") }?.removePrefix("account:"),
            label =
                t.firstOrNull { it.startsWith("label:") }?.let { term ->
                    ColourFlag.entries.firstOrNull { key(it) == term.removePrefix("label:") }
                },
        )
    }

    private fun with(
        query: String,
        drop: (String) -> Boolean,
        add: String?,
    ) = (tokens(query).filterNot(drop) + listOfNotNull(add)).joinToString(" ")

    override fun searchWithFlag(
        query: String,
        flag: SearchFlag,
        on: Boolean,
    ): String {
        val token =
            when (flag) {
                SearchFlag.HAS_ATTACHMENT -> "has:attachment"
                SearchFlag.UNREAD -> "is:unread"
                SearchFlag.FLAGGED -> "is:flagged"
            }
        return with(query, { it == token }, token.takeIf { on })
    }

    override fun searchWithoutFrom(query: String) = with(query, { it.startsWith("from:") }, null)

    override fun searchWithAccount(
        query: String,
        account: String?,
    ) = with(query, { it.startsWith("account:") }, account?.let { "account:$it" })

    override fun searchWithLabel(
        query: String,
        label: ColourFlag?,
    ) = with(query, { it.startsWith("label:") }, label?.let { "label:${key(it)}" })

    /** The English name the core's `label_key` writes: `todo`, not `to_do`. */
    private fun key(flag: ColourFlag) = flag.name.lowercase().replace("_", "")
}

@OptIn(ExperimentalCoroutinesApi::class)
class SearchViewModelTest {
    private val scheduler = TestCoroutineScheduler()

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun typingSearchesLocallyAfterAPause() {
        val core = FakeSearch().apply { local = mapOf("lun" to listOf(summary(1))) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("lun")
        assertNull(vm.state.value.results)
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertEquals(
            listOf(1L),
            vm.state.value.results
                ?.map { it.id },
        )
        assertEquals(0, core.serverAsked)
    }

    @Test
    fun shownResultsFollowAChangeWithoutSearchingAgain() {
        // #1026: the background refresh after "moved or deleted" removes the stale row; the hit leaves the shown
        // results half a second after the change event, with no new search typed.
        val core = FakeSearch().apply { local = mapOf("lun" to listOf(summary(1), summary(2))) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        vm.onQueryChange("lun")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertEquals(
            listOf(1L, 2L),
            vm.state.value.results
                ?.map { it.id },
        )
        core.local = mapOf("lun" to listOf(summary(1)))
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(7)))
        scheduler.advanceTimeBy(RESULTS_REFRESH_MS + 1)
        scheduler.runCurrent()
        assertEquals(
            listOf(1L),
            vm.state.value.results
                ?.map { it.id },
        )
        assertEquals(0, core.serverAsked)
    }

    @Test
    fun aFailedSearchIsSaidAndKeepsTheResultsFoundBefore() {
        // #792: never "no results" for a search that failed.
        val core = FakeSearch().apply { local = mapOf("lun" to listOf(summary(1))) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("lun")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertFalse(vm.state.value.failed)
        core.localFailure = SyncErrorKind.BUSY
        vm.retry()
        scheduler.runCurrent()
        assertTrue("said", vm.state.value.failed)
        assertEquals(
            listOf(1L),
            vm.state.value.results
                ?.map { it.id },
        )
        core.localFailure = null
        vm.retry()
        scheduler.runCurrent()
        assertFalse(vm.state.value.failed)
    }

    @Test
    fun aDraftMatchingTheQueryIsFoundWithNoMessages() {
        // #1300: the text of a draft saved on this device is found, though no message matches.
        val core = FakeSearch().apply { drafts = mapOf("lunch" to listOf(draft(5))) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("lunch")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertEquals(emptyList<MessageSummary>(), vm.state.value.results)
        assertEquals(
            listOf(5L),
            vm.state.value.drafts
                .map { it.draft.id },
        )
        assertFalse(vm.state.value.failed)
        assertEquals("this account's drafts", 1L, core.draftsAsked.last().first)
        vm.onQueryChange("")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertEquals("a blank query lists no drafts", emptyList<DraftSearchResult>(), vm.state.value.drafts)
    }

    @Test
    fun theDraftSearchLeavesOutTheMessagesShown() {
        // #1300: a draft whose server copy is already listed is asked to be left out, so it isn't listed twice.
        val core = FakeSearch().apply { local = mapOf("lunch" to listOf(summary(1), summary(2))) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("lunch")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertEquals(listOf(1L, 2L), core.draftsAsked.last().second)
    }

    @Test
    fun theUnifiedSearchFindsEveryAccountsDrafts() {
        val core = FakeSearch().apply { drafts = mapOf("lunch" to listOf(draft(5, account = 2))) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        vm.onQueryChange("lunch")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertNull("every account", core.draftsAsked.last().first)
        assertEquals(
            listOf(5L),
            vm.state.value.drafts
                .map { it.draft.id },
        )
    }

    @Test
    fun aFailedDraftSearchIsAFailedSearch() {
        // #1300, #792: drafts that couldn't be read are never shown as "no drafts".
        val core =
            FakeSearch().apply {
                local = mapOf("lunch" to listOf(summary(1)))
                draftFailure = SyncErrorKind.BUSY
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("lunch")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertTrue(vm.state.value.failed)
        core.draftFailure = null
        core.drafts = mapOf("lunch" to listOf(draft(5)))
        vm.retry()
        scheduler.runCurrent()
        assertFalse(vm.state.value.failed)
        assertEquals(
            listOf(5L),
            vm.state.value.drafts
                .map { it.draft.id },
        )
        assertEquals(
            listOf(1L),
            vm.state.value.results
                ?.map { it.id },
        )
    }

    @Test
    fun aFailedDraftReadStillListsTheMessagesFound() {
        // #1300 self-review: a new query whose drafts couldn't be read still lists its messages, and says it failed.
        val core =
            FakeSearch().apply {
                local = mapOf("lunch" to listOf(summary(1)))
                draftFailure = SyncErrorKind.BUSY
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("lunch")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertTrue(vm.state.value.failed)
        assertEquals(
            listOf(1L),
            vm.state.value.results
                ?.map { it.id },
        )
        assertEquals(emptyList<DraftSearchResult>(), vm.state.value.drafts)
    }

    @Test
    fun aFailedDraftReadAfterTheServerAnswersShowsNoStaleDrafts() {
        // #1300 self-review: a draft listed before the server answered may now be listed as its copy; if the drafts
        // can't be read again, none is shown and the screen says the search failed.
        val gate = CompletableDeferred<Unit>()
        val core =
            FakeSearch().apply {
                local = mapOf("lunch" to emptyList())
                server = mapOf("lunch" to listOf(summary(9)))
                drafts = mapOf("lunch" to listOf(draft(5)))
                serverGate = gate
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        vm.onQueryChange("lunch")
        vm.submit()
        scheduler.runCurrent()
        assertEquals(
            listOf(5L),
            vm.state.value.drafts
                .map { it.draft.id },
        )
        core.draftFailure = SyncErrorKind.BUSY
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals(
            listOf(9L),
            vm.state.value.results
                ?.map { it.id },
        )
        assertEquals(emptyList<DraftSearchResult>(), vm.state.value.drafts)
        assertTrue(vm.state.value.failed)
    }

    @Test
    fun comingBackFromComposeShowsTheDraftsAsTheyAreNow() {
        // #1300 self-review: a draft sent or discarded in compose leaves the results when search shows again.
        val core = FakeSearch().apply { drafts = mapOf("lunch" to listOf(draft(5), draft(6))) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.shownAgain()
        scheduler.runCurrent()
        assertTrue("nothing before a first search", core.draftsAsked.isEmpty())
        vm.onQueryChange("lunch")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertEquals(
            listOf(5L, 6L),
            vm.state.value.drafts
                .map { it.draft.id },
        )
        core.drafts = mapOf("lunch" to listOf(draft(6)))
        vm.shownAgain()
        scheduler.runCurrent()
        assertEquals(
            listOf(6L),
            vm.state.value.drafts
                .map { it.draft.id },
        )
    }

    @Test
    fun aFailedSearchNeverListsAnotherQuerysResults() {
        // #808 review: "lun" found something; "lunch" fails: "lun"'s results aren't shown for "lunch".
        val core = FakeSearch().apply { local = mapOf("lun" to listOf(summary(1))) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("lun")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        core.localFailure = SyncErrorKind.BUSY
        vm.onQueryChange("lunch")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertTrue(vm.state.value.failed)
        assertNull(vm.state.value.results)
        vm.onQueryChange("lunc")
        assertFalse("a new query starts without the failure", vm.state.value.failed)
    }

    @Test
    fun submittingAsksTheServerAndRemembersTheQuery() {
        val core =
            FakeSearch().apply {
                local = mapOf("zebra" to emptyList())
                afterServer = mapOf("zebra" to listOf(summary(9)))
            }
        val settings = FakeAppSettings()
        val vm = SearchViewModel(core, settings, 1, 7)
        vm.onQueryChange("zebra")
        vm.submit()
        scheduler.runCurrent()
        assertEquals(1, core.serverAsked)
        assertEquals(
            listOf(9L),
            vm.state.value.results
                ?.map { it.id },
        )
        assertFalse(vm.state.value.searchingServer)
        assertEquals(listOf("zebra"), settings.recentSearches.value)
    }

    @Test
    fun offlineKeepsTheLocalResults() {
        val core =
            FakeSearch().apply {
                local = mapOf("lunch" to listOf(summary(1)))
                serverFailure = SyncErrorKind.NETWORK
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("lunch")
        vm.submit()
        scheduler.runCurrent()
        assertEquals(
            listOf(1L),
            vm.state.value.results
                ?.map { it.id },
        )
        assertFalse(vm.state.value.searchingServer)
        // #1339: never "no matches on the server" when it wasn't asked (offline, refused).
        assertFalse(vm.state.value.serverSearched)
        // The search key never promised the server: no notice (#1339 review).
        assertEquals(emptyList<Int>(), notices(vm))
        // Search the server did: a notice says it couldn't be searched.
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(listOf(app.mailcrane.R.string.search_server_failed), notices(vm))
        assertFalse(vm.state.value.serverSearched)
    }

    private fun notices(vm: SearchViewModel) =
        vm.notices.items.value
            .map { it.value }

    @Test
    fun aFailureForAnOldQueryIsNotSaidOnANewOne() {
        // #1339 review: the query changed while the server was asked, and then it failed.
        val gate = CompletableDeferred<Unit>()
        val core =
            FakeSearch().apply {
                local = mapOf("zebrafish" to emptyList(), "zebra" to emptyList())
                serverFailure = SyncErrorKind.NETWORK
                serverGate = gate
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("zebrafish")
        vm.searchServer()
        scheduler.runCurrent()
        vm.onQueryChange("zebra")
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals(emptyList<Int>(), notices(vm))
        assertFalse(vm.state.value.searchingServer)
    }

    @Test
    fun aServerThatWasNotAskedIsNotSaidToHaveNoMatches() {
        // #1339 review: a query whose in: or account: leaves the folder out, or with nothing the server can
        // search, asks nothing; the screen keeps offering to search the server rather than saying "no matches".
        val core =
            FakeSearch().apply {
                local = mapOf("in:archive zebrafish" to emptyList())
                asked = false
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("in:archive zebrafish")
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(emptyList<Long>(), ids(vm))
        assertFalse(vm.state.value.serverSearched)
        // ...and says why the button did nothing (#1339 review), but the search key stays quiet.
        assertEquals(listOf(app.mailcrane.R.string.search_server_not_asked), notices(vm))
        vm.submit()
        scheduler.runCurrent()
        assertEquals(1, notices(vm).size)
    }

    @Test
    fun anotherFolderOfTheAccountIsTheOneTheServerIsAskedAbout() {
        // #1390: the model is kept per account; search opened from another folder asks the server about that one.
        val core = FakeSearch().apply { afterServer = mapOf("lunch" to listOf(summary(2))) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.showFolder(8)
        scheduler.runCurrent()
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(listOf(8L), core.foldersAsked)
    }

    @Test
    fun aServerAnswerForOnlyTheNewerMessagesIsKeptUntilTheQueryChanges() {
        // #2699: the server's search stopped at its cap; its matches are shown and the screen says it was partial.
        val core =
            FakeSearch().apply {
                imapFolders = setOf(7)
                server = mapOf("lunch" to listOf(summary(2)))
                incomplete = true
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertTrue(vm.state.value.serverSearched)
        assertTrue(vm.state.value.serverIncomplete)
        assertEquals(listOf(2L), ids(vm))
        vm.onQueryChange("dinner")
        assertFalse(vm.state.value.serverIncomplete)
    }

    @Test
    fun aServerThatWasNotAskedIsNeverCalledIncomplete() {
        // #2699: only an asked search can be partial.
        val core =
            FakeSearch().apply {
                imapFolders = setOf(7)
                asked = false
                incomplete = true
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertFalse(vm.state.value.serverIncomplete)
    }

    @Test
    fun anotherFolderDropsTheLastFoldersServerMatchesAndChecksAgain() {
        // #1390: a JMAP-like folder (no server to ask) after an IMAP one; the server matches were the old folder's.
        val core =
            FakeSearch().apply {
                imapFolders = setOf(7)
                local = mapOf("lunch" to listOf(summary(1)))
                server = mapOf("lunch" to listOf(summary(2)))
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        assertTrue(vm.state.value.canSearchServer)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertTrue(vm.state.value.serverSearched)
        assertEquals(listOf(1L, 2L), ids(vm)?.sorted())
        vm.showFolder(9)
        scheduler.runCurrent()
        assertFalse(vm.state.value.canSearchServer)
        assertFalse(vm.state.value.serverSearched)
        assertEquals(listOf(1L), ids(vm))
        // The query and its local results stay: they are for the whole account.
        assertEquals("lunch", vm.state.value.query)
    }

    @Test
    fun aLocalMatchTheServerAlsoFoundStaysAfterAFolderSwitch() {
        // #1390 self-review: message 1 matches here and on the last folder's server; it is a local match still.
        val core =
            FakeSearch().apply {
                local = mapOf("lunch" to listOf(summary(1)))
                server = mapOf("lunch" to listOf(summary(1), summary(2)))
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(listOf(1L, 2L), ids(vm)?.sorted())
        vm.showFolder(8)
        scheduler.runCurrent()
        assertEquals(listOf(1L), ids(vm))
    }

    @Test
    fun aSubmitJustBeforeAFolderSwitchStillSearchesHere() {
        // #1390 self-review: the switch drops only the server's answer for the last folder, not the local search
        // or the recent search.
        val settings = FakeAppSettings()
        val core = FakeSearch().apply { local = mapOf("invoice" to listOf(summary(3))) }
        val vm = SearchViewModel(core, settings, 1, 7)
        vm.onQueryChange("invoice")
        vm.submit()
        vm.showFolder(8)
        scheduler.runCurrent()
        assertEquals(listOf(3L), ids(vm))
        assertEquals(listOf("invoice"), settings.recentSearches.value)
    }

    @Test
    fun aServerSearchOfTheLastFolderIsDropped() {
        val gate = CompletableDeferred<Unit>()
        val core =
            FakeSearch().apply {
                local = mapOf("lunch" to listOf(summary(1)))
                server = mapOf("lunch" to listOf(summary(2)))
                serverGate = gate
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertTrue(vm.state.value.searchingServer)
        vm.showFolder(8)
        gate.complete(Unit)
        scheduler.runCurrent()
        assertFalse(vm.state.value.searchingServer)
        assertFalse(vm.state.value.serverSearched)
        assertEquals(listOf(1L), ids(vm))
    }

    @Test
    fun aFolderShownWhileTheServerAnswerIsMergedDoesntGetIt() {
        // #1390 review: the last folder's server answer came, and its merge was waiting on this device's search
        // when the folder changed.
        val gate = CompletableDeferred<Unit>()
        val core =
            FakeSearch().apply {
                local = mapOf("lunch" to listOf(summary(1)))
                server = mapOf("lunch" to listOf(summary(2)))
                afterServerGate = gate
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(listOf(7L), core.foldersAsked)
        vm.showFolder(8)
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals(listOf(1L), ids(vm))
        assertFalse(vm.state.value.serverSearched)
        assertEquals(emptyList<Long>(), vm.state.value.serverIds)
    }

    @Test
    fun aSearchWaitingOnTheCheckWaitsForTheLatestFolders() {
        // #1390 review: the folder changed twice while Search the server waited for the check; the first check,
        // cancelled, must not end the wait with "no server to ask".
        val gate = CompletableDeferred<Unit>()
        val core = FakeSearch().apply { local = mapOf("lunch" to emptyList()) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        core.checkGate = gate
        vm.showFolder(8)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        vm.showFolder(9)
        scheduler.runCurrent()
        assertTrue("nothing asked before the check answers", core.foldersAsked.isEmpty())
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals(listOf(9L), core.foldersAsked)
    }

    @Test
    fun theLastFoldersServerOnlyMatchesLeaveAtOnce() {
        // #1390 review: even when this device's search again fails, folder 7's server matches don't stay listed
        // in folder 8 as if they were local.
        val core =
            FakeSearch().apply {
                local = mapOf("lunch" to listOf(summary(1)))
                server = mapOf("lunch" to listOf(summary(2)))
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(listOf(1L, 2L), ids(vm)?.sorted())
        core.localFailure = SyncErrorKind.NETWORK
        vm.showFolder(8)
        assertEquals(listOf(1L), ids(vm))
        scheduler.runCurrent()
        assertEquals(listOf(1L), ids(vm))
    }

    @Test
    fun theUnifiedInboxAndAnAccountNeverShareAModel() {
        // #1390: they have models of their own (searchViewModelKey); a cross-over is ignored, not half applied.
        val core = FakeSearch()
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        vm.showFolder(UNIFIED_FOLDER_ID)
        scheduler.runCurrent()
        assertFalse(vm.state.value.everyAccount)
        assertTrue(vm.state.value.canSearchServer)
        val all = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        all.showFolder(7)
        scheduler.runCurrent()
        assertTrue(all.state.value.everyAccount)
        assertFalse(all.state.value.canSearchServer)
    }

    @Test
    fun aJmapFolderNeverAsksTheServer() {
        val core = FakeSearch().apply { imap = false }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        vm.onQueryChange("zebrafish")
        vm.submit()
        scheduler.runCurrent()
        assertEquals(0, core.serverAsked)
        assertFalse(vm.state.value.searchingServer)
        assertEquals(emptyList<Int>(), notices(vm))
    }

    @Test
    fun aServerMatchThatIsAnotherCopyOfALocalResultIsListedOnce() {
        // #1339 review: the same message in INBOX and All Mail; the local search lists the copy it picks, and the
        // server's copy of it is left out rather than listed a second time.
        val core =
            FakeSearch().apply {
                local = mapOf("lunch" to listOf(summary(1)))
                server = mapOf("lunch" to listOf(summary(5), summary(6, date = 500)))
                copyOf = mapOf(5L to 1L)
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("lunch")
        // Local results: the search key no longer asks the server (#2052); the button does.
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(listOf(1L, 6L), ids(vm))
        changed(core)
        assertEquals(listOf(1L, 6L), ids(vm))
    }

    @Test
    fun aServerMatchHiddenByAFilterComesBackWhenItPassesAgain() {
        // #1339 review: the server's matches are kept whole; only what's shown follows the filters.
        val core =
            FakeSearch().apply {
                local = mapOf("zebrafish" to emptyList())
                server = mapOf("zebrafish" to listOf(summary(9)))
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("zebrafish")
        vm.submit()
        scheduler.runCurrent()
        assertEquals(listOf(9L), ids(vm))
        core.filteredOut = setOf(9L)
        changed(core)
        assertEquals(emptyList<Long>(), ids(vm))
        core.filteredOut = emptySet()
        changed(core)
        assertEquals(listOf(9L), ids(vm))
        assertEquals(1, core.serverAsked)
    }

    private fun ids(vm: SearchViewModel) =
        vm.state.value.results
            ?.map { it.id }

    private fun changed(core: FakeSearch) {
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(7)))
        scheduler.advanceTimeBy(RESULTS_REFRESH_MS + 1)
        scheduler.runCurrent()
    }

    @Test
    fun aServerMatchFoundByItsBodyIsListedAndStaysAfterAChange() {
        // #1339: the body was never downloaded, so this device finds nothing; the server's match is listed, and
        // the refresh after a change event (#1026) keeps it until a sync removes it.
        val core =
            FakeSearch().apply {
                local = mapOf("zebrafish" to emptyList())
                server = mapOf("zebrafish" to listOf(summary(9)))
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        vm.onQueryChange("zebrafish")
        vm.submit()
        scheduler.runCurrent()
        assertEquals(listOf(9L), ids(vm))
        assertTrue(vm.state.value.serverSearched)
        changed(core)
        assertEquals(listOf(9L), ids(vm))
        assertTrue("read again, not searched again", core.matchesReadAgain > 0)
        assertEquals(1, core.serverAsked)
        core.gone = setOf(9L)
        changed(core)
        assertEquals(emptyList<Long>(), ids(vm))
        assertTrue("still asked: no matches anywhere", vm.state.value.serverSearched)
    }

    @Test
    fun localAndServerMatchesComeOnceNewestFirst() {
        val a = summary(1, date = 2_000)
        val b = summary(2, date = 3_000)
        val core =
            FakeSearch().apply {
                local = mapOf("lunch" to listOf(a))
                server = mapOf("lunch" to listOf(a, b))
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(listOf(2L, 1L), ids(vm))
    }

    @Test
    fun theServerFindingNothingIsSaid() {
        val core = FakeSearch().apply { local = mapOf("zebrafish" to emptyList()) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("zebrafish")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertEquals(emptyList<Long>(), ids(vm))
        assertFalse("not asked yet", vm.state.value.serverSearched)
        vm.submit()
        scheduler.runCurrent()
        assertEquals(emptyList<Long>(), ids(vm))
        assertTrue(vm.state.value.serverSearched)
        vm.onQueryChange("zebra")
        assertFalse("a new query isn't asked yet", vm.state.value.serverSearched)
        assertEquals(emptyList<Long>(), vm.state.value.serverIds)
    }

    @Test
    fun serverMatchesForAnOldQueryNeverLandOnANewOne() {
        // #808: the query changed while the server was asked.
        val gate = CompletableDeferred<Unit>()
        val core =
            FakeSearch().apply {
                local = mapOf("zebrafish" to emptyList(), "zebra" to listOf(summary(1)))
                server = mapOf("zebrafish" to listOf(summary(9)))
                serverGate = gate
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("zebrafish")
        vm.submit()
        scheduler.runCurrent()
        assertTrue(vm.state.value.searchingServer)
        vm.onQueryChange("zebra")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals(listOf(1L), ids(vm))
        assertFalse(vm.state.value.serverSearched)
        assertFalse(vm.state.value.searchingServer)
    }

    @Test
    fun onlyAnImapFolderCanSearchAServer() {
        val vm = SearchViewModel(FakeSearch(), FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        scheduler.runCurrent()
        assertFalse(vm.state.value.canSearchServer)
        assertTrue(vm.state.value.everyAccount)
        val imap = SearchViewModel(FakeSearch(), FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        assertTrue(imap.state.value.canSearchServer)
        assertFalse(imap.state.value.everyAccount)
        // #1339 review: a JMAP or local account's folder offers no button that could never work.
        val jmap = SearchViewModel(FakeSearch().apply { this.imap = false }, FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        assertFalse(jmap.state.value.canSearchServer)
        assertFalse(jmap.state.value.everyAccount)
    }

    @Test
    fun aFolderWithNoServerYetIsAskedAgainWhenItsMailChanges() {
        // #1572 review: a new JMAP account can search the server only once its first sync kept a state; the button
        // shows when that sync's mail arrives, without opening search again.
        val core = FakeSearch().apply { imap = false }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        assertFalse(vm.state.value.canSearchServer)
        core.imap = true
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(7)))
        scheduler.advanceTimeBy(RESULTS_REFRESH_MS + 1)
        scheduler.runCurrent()
        assertTrue(vm.state.value.canSearchServer)
    }

    @Test
    fun chipsEditTheQueryAndSearchWithIt() {
        val core = FakeSearch().apply { local = mapOf("lunch is:unread" to listOf(summary(4))) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("lunch")
        vm.onFlag(SearchFlag.UNREAD, true)
        assertEquals("lunch is:unread", vm.state.value.query)
        assertTrue(vm.state.value.filters.unread)
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertEquals(
            listOf(4L),
            vm.state.value.results
                ?.map { it.id },
        )
        vm.onFlag(SearchFlag.UNREAD, false)
        assertEquals("lunch", vm.state.value.query)
        assertFalse(vm.state.value.filters.unread)
        vm.onAccount("ann@example.net")
        assertEquals("ann@example.net", vm.state.value.filters.account)
        vm.onAccount(null)
        assertEquals("lunch", vm.state.value.query)
    }

    @Test
    fun theColourChipSetsSwapsAndClearsTheLabelTerm() {
        // #262: one colour at a time, through the core's query editing.
        val vm = SearchViewModel(FakeSearch(), FakeAppSettings(), 1, 7)
        vm.onQueryChange("lunch")
        vm.onLabel(ColourFlag.WORK)
        assertEquals("lunch label:work", vm.state.value.query)
        assertEquals(ColourFlag.WORK, vm.state.value.filters.label)
        vm.onLabel(ColourFlag.LATER)
        assertEquals("lunch label:later", vm.state.value.query)
        vm.onLabel(null)
        assertEquals("lunch", vm.state.value.query)
        assertEquals(null, vm.state.value.filters.label)
    }

    @Test
    fun theFromChipStartsATermToTypeIntoAndRemovesFilledOnes() {
        val vm = SearchViewModel(FakeSearch(), FakeAppSettings(), 1, 7)
        vm.onQueryChange("lunch")
        vm.onFrom()
        assertEquals("lunch from:", vm.state.value.query)
        vm.onQueryChange("lunch from:ana")
        assertEquals(listOf("ana"), vm.state.value.filters.from)
        vm.onFrom()
        assertEquals("lunch", vm.state.value.query)
    }

    @Test
    fun searchingFromTheUnifiedInboxCoversEveryAccountAndSkipsTheServer() {
        val core = FakeSearch().apply { everywhere = mapOf("lunch" to listOf(summary(2), summary(3))) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        vm.onQueryChange("lunch")
        vm.submit()
        scheduler.runCurrent()
        assertEquals(
            listOf(2L, 3L),
            vm.state.value.results
                ?.map { it.id },
        )
        assertTrue(core.everywhereAsked > 0)
        assertEquals(0, core.serverAsked)
        assertFalse(vm.state.value.searchingServer)
    }

    /** All inboxes over two IMAP accounts (#1573): account 1's Inbox is folder 10, account 2's folder 20. */
    private fun twoAccounts(
        local: List<MessageSummary> = emptyList(),
        one: List<MessageSummary> = listOf(summary(5, date = 2_000)),
        two: List<MessageSummary> = listOf(summary(6, date = 3_000)),
    ) = FakeSearch().apply {
        inboxes = listOf(SearchInbox(1, 10), SearchInbox(2, 20))
        everywhere = mapOf("lunch" to local)
        inboxServer = mapOf(10L to mapOf("lunch" to one), 20L to mapOf("lunch" to two))
    }

    private fun SearchViewModel.accounts() = state.value.results?.map { it.id to it.accountId }

    @Test
    fun allInboxesAsksEachAccountsServerSideBySideAndListsEachMatchUnderItsAccount() {
        // #1573: the oracle is the fixtures, newest first, each server match with the account it was stored in.
        val core = twoAccounts(local = listOf(summary(1, date = 1_000)))
        val gates = mapOf(10L to CompletableDeferred<Unit>(), 20L to CompletableDeferred())
        core.folderGates = gates
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        scheduler.runCurrent()
        assertTrue(vm.state.value.canSearchServer)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        // Both asked before either answered.
        assertEquals(2, core.mostInFlight)
        assertEquals(listOf(10L, 20L), core.foldersAsked.sorted())
        gates.getValue(10L).complete(Unit)
        scheduler.runCurrent()
        // Merged once, when every server has answered.
        assertEquals(listOf(1L to 0L), vm.accounts())
        assertTrue(vm.state.value.searchingServer)
        gates.getValue(20L).complete(Unit)
        scheduler.runCurrent()
        assertEquals(listOf(6L to 2L, 5L to 1L, 1L to 0L), vm.accounts())
        assertTrue(vm.state.value.serverSearched)
        assertFalse(vm.state.value.searchingServer)
        assertEquals(1, core.everyAccountMatchesRead)
        assertEquals(emptyList<Int>(), notices(vm))
    }

    @Test
    fun allInboxesShowsTheAnswersThatCameWhenOneServerIsOffline() {
        // #1573: account 2 is offline. Account 1's match shows; the search isn't complete, and the button says so.
        val core = twoAccounts().apply { failingFolders = setOf(20L) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(listOf(5L to 1L), vm.accounts())
        assertFalse(vm.state.value.serverSearched)
        assertEquals(listOf(app.mailcrane.R.string.search_some_servers_failed), notices(vm))
    }

    @Test
    fun allInboxesSaysTheServerFailedWhenEveryServerIsOffline() {
        val core = twoAccounts().apply { failingFolders = setOf(10L, 20L) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(emptyList<Pair<Long, Long>>(), vm.accounts())
        assertFalse(vm.state.value.serverSearched)
        assertFalse(vm.state.value.searchingServer)
        assertEquals(listOf(app.mailcrane.R.string.search_servers_failed), notices(vm))
    }

    @Test
    fun allInboxesHasSearchedTheServersWhenEveryOneAnsweredWithNothing() {
        val core = twoAccounts(one = emptyList(), two = emptyList())
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(emptyList<Pair<Long, Long>>(), vm.accounts())
        assertTrue(vm.state.value.serverSearched)
        assertEquals(emptyList<Int>(), notices(vm))
    }

    @Test
    fun allInboxesSaysOlderMessagesWerentSearchedWhenOneServerSearchedOnlyItsNewerOnes() {
        // #3049: account 2's server stopped at its cap (#2699). Its answer counts, but the search is partial.
        val core = twoAccounts(one = emptyList(), two = emptyList()).apply { incompleteFolders = setOf(20L) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertTrue(vm.state.value.serverSearched)
        assertTrue(vm.state.value.serverIncomplete)
        assertEquals(emptyList<Int>(), notices(vm))
        vm.onQueryChange("dinner")
        assertFalse(vm.state.value.serverIncomplete)
    }

    @Test
    fun allInboxesIsCompleteWhenEveryServerSearchedEverything() {
        // #3049: with no partial answer, All inboxes says it searched every Inbox.
        val core = twoAccounts(one = emptyList(), two = emptyList())
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertTrue(vm.state.value.serverSearched)
        assertFalse(vm.state.value.serverIncomplete)
    }

    @Test
    fun allInboxesCountsOnlyTheServersThereAreToAsk() {
        // #1573: a local account has no server and is left out of the count; a signed-out one keeps the search
        // incomplete. One the query leaves out (its account:) answers it wasn't asked: the servers the query is for
        // have all answered (#1573 self-review). None asked says so.
        data class Case(
            val name: String,
            val folders: List<Long>,
            val searched: Boolean,
            val notices: List<Int> = emptyList(),
            val setup: FakeSearch.() -> Unit,
        )
        val cases =
            listOf(
                // A local account's Inbox: no server to ask, and none it would ask (the core says so, #1573 review).
                Case("one IMAP account and one local", listOf(10L), searched = true) {
                    imapFolders = setOf(10L)
                    leftOutByQuery = setOf(20L)
                },
                // #1573 review round 2: a JMAP account before its first sync has no server to ask yet, though the
                // query is for its Inbox: it wasn't searched.
                Case(
                    "account 2 JMAP, no first sync yet",
                    listOf(10L),
                    searched = false,
                    notices = listOf(app.mailcrane.R.string.search_some_inboxes_not_searched),
                ) { imapFolders = setOf(10L) },
                // #1573 review: a signed-out account the query is for makes Search the servers say so, rather than
                // seem to do nothing.
                Case(
                    "account 2 signed out",
                    listOf(10L),
                    searched = false,
                    notices = listOf(app.mailcrane.R.string.search_some_inboxes_not_searched),
                ) {
                    inboxes = listOf(SearchInbox(1, 10), SearchInbox(2, 20, signedOut = true))
                },
                Case("account 2 signed out and left out by the query", listOf(10L), searched = true) {
                    inboxes = listOf(SearchInbox(1, 10), SearchInbox(2, 20, signedOut = true))
                    leftOutByQuery = setOf(20L)
                },
                Case("account 2 left out by the query", listOf(10L, 20L), searched = true) {
                    notAskedFolders = setOf(20L)
                    leftOutByQuery = setOf(20L)
                },
                // #1573 review: an Inbox the query is for answers it wasn't asked (a JMAP account or folder not
                // synced yet): it wasn't searched.
                Case(
                    "account 2 not synced yet",
                    listOf(10L, 20L),
                    searched = false,
                    notices = listOf(app.mailcrane.R.string.search_some_inboxes_not_searched),
                ) { notAskedFolders = setOf(20L) },
                Case(
                    "neither server asked",
                    listOf(10L, 20L),
                    searched = false,
                    notices = listOf(app.mailcrane.R.string.search_servers_not_asked),
                ) { notAskedFolders = setOf(10L, 20L) },
            )
        for (case in cases) {
            val core = twoAccounts().apply(case.setup)
            val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
            vm.onQueryChange("lunch")
            vm.searchServer()
            scheduler.runCurrent()
            assertEquals(case.name, case.folders, core.foldersAsked.sorted())
            assertEquals(case.name, case.searched, vm.state.value.serverSearched)
            assertEquals(case.name, case.notices, notices(vm))
        }
    }

    @Test
    fun allInboxesAsksTheAccountsThereAreWhenTheServersAreSearched() {
        // #1573 self-review: account 2 signs back in while search is open, and account 3 is added. Both are asked.
        val core = twoAccounts().apply { inboxes = listOf(SearchInbox(1, 10), SearchInbox(2, 20, signedOut = true)) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        scheduler.runCurrent()
        assertTrue(vm.state.value.canSearchServer)
        core.inboxes = listOf(SearchInbox(1, 10), SearchInbox(2, 20), SearchInbox(3, 30))
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(listOf(10L, 20L, 30L), core.foldersAsked.sorted())
        assertTrue(vm.state.value.serverSearched)
        assertEquals(listOf(6L to 2L, 5L to 1L), vm.accounts())
    }

    @Test
    fun allInboxesServerMatchesKeepTheirAccountAndColourWhenTheyCantBeReadAgain() {
        // #1573 self-review: the matches as the servers answered, each with its account's marker colour.
        val core =
            twoAccounts().apply {
                inboxes = listOf(SearchInbox(1, 10, color = 3u), SearchInbox(2, 20, color = 4u))
                everyAccountMatchesFail = true
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(
            listOf(Triple(6L, 2L, 4u), Triple(5L, 1L, 3u)),
            vm.state.value.results
                ?.map { Triple(it.id, it.accountId, it.accountColor) },
        )
    }

    @Test
    fun allInboxesOffersNoServerWhenEveryAccountIsLocalOrSignedOut() {
        val core =
            twoAccounts().apply {
                imapFolders = setOf(20L)
                inboxes = listOf(SearchInbox(1, 10), SearchInbox(2, 20, signedOut = true))
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertFalse(vm.state.value.canSearchServer)
        assertEquals(0, core.serverAsked)
    }

    @Test
    fun allInboxesWithNoAccountLeftToAskSaysSoAndHidesTheButton() {
        // #1573 review: every account signed out after the check offered the button. Not "couldn't be searched":
        // no account's server can be searched now, and the button goes.
        val core = twoAccounts()
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        scheduler.runCurrent()
        assertTrue(vm.state.value.canSearchServer)
        core.inboxes = listOf(SearchInbox(1, 10, signedOut = true), SearchInbox(2, 20, signedOut = true))
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(0, core.serverAsked)
        assertEquals(listOf(app.mailcrane.R.string.search_servers_none_to_ask), notices(vm))
        assertFalse(vm.state.value.canSearchServer)
        assertFalse(vm.state.value.serverSearched)
        assertFalse(vm.state.value.searchingServer)
    }

    @Test
    fun allInboxesThatCantReadTheAccountsSaysTheSearchFailedAndKeepsTheButton() {
        // #1573 review: the accounts can't be read for a moment. A failure, not "no account to ask".
        val core = twoAccounts()
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        scheduler.runCurrent()
        core.inboxesFail = true
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(listOf(app.mailcrane.R.string.search_servers_failed), notices(vm))
        assertTrue(vm.state.value.canSearchServer)
        assertFalse(vm.state.value.serverSearched)
    }

    @Test
    fun allInboxesShownAgainBringsTheButtonBackOnceAnAccountSignsIn() {
        // #1573 review: every account was signed out, then one signs in elsewhere with no new mail.
        val core =
            twoAccounts().apply {
                inboxes = listOf(SearchInbox(1, 10, signedOut = true), SearchInbox(2, 20, signedOut = true))
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        scheduler.runCurrent()
        assertFalse(vm.state.value.canSearchServer)
        core.inboxes = listOf(SearchInbox(1, 10), SearchInbox(2, 20, signedOut = true))
        vm.shownAgain()
        scheduler.runCurrent()
        assertTrue(vm.state.value.canSearchServer)
    }

    @Test
    fun allInboxesSearchKeyCountsTheAccountsThereAreNow() {
        // #1573 review: account 2, signed out when search opened, signs back in, and only its Inbox has unsearched
        // text. The search key asks: the Inboxes are read again, not taken from the last check.
        val core =
            twoAccounts().apply {
                inboxes = listOf(SearchInbox(1, 10), SearchInbox(2, 20, signedOut = true))
                unsearchedPerFolder = mapOf(20L to 3)
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        scheduler.runCurrent()
        core.inboxes = listOf(SearchInbox(1, 10), SearchInbox(2, 20))
        vm.onQueryChange("lunch")
        vm.submit()
        scheduler.runCurrent()
        assertEquals(listOf(10L, 20L), core.foldersAsked.sorted())
    }

    @Test
    fun allInboxesIgnoresLateAnswersForAnOldQuery() {
        val core = twoAccounts()
        val gate = CompletableDeferred<Unit>()
        core.folderGates = mapOf(20L to gate)
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        vm.onQueryChange("dinner")
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals("dinner", vm.state.value.query)
        assertTrue(
            vm.state.value.results
                .orEmpty()
                .none { it.id == 5L || it.id == 6L },
        )
        assertFalse(vm.state.value.serverSearched)
        assertFalse(vm.state.value.searchingServer)
    }

    @Test
    fun allInboxesListsAServerMatchThatIsAlsoALocalResultOnce() {
        val core = twoAccounts(local = listOf(summary(5, date = 2_000).copy(accountId = 1)))
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        vm.onQueryChange("lunch")
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(listOf(6L to 2L, 5L to 1L), vm.accounts())
    }

    @Test
    fun allInboxesSearchKeyAsksTheServersWhenNothingWasFoundHere() {
        // #2052's rule from All inboxes (#1573): nothing found here, text unsearched in an Inbox the servers are
        // asked about.
        val core = twoAccounts()
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        vm.onQueryChange("lunch")
        vm.submit()
        scheduler.runCurrent()
        assertEquals(listOf(6L to 2L, 5L to 1L), vm.accounts())
        core.foldersAsked.clear()
        // Every Inbox's text searched: the key doesn't ask.
        val searched = twoAccounts().apply { unsearchedInFolder = 0 }
        val other = SearchViewModel(searched, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        other.onQueryChange("lunch")
        other.submit()
        scheduler.runCurrent()
        assertEquals(0, searched.serverAsked)
    }

    @Test
    fun theSearchKeyAsksTheServerByItselfOnlyWhenThatCanFindWhatThisPhoneCouldnt() {
        // #2052: the auto-ask rules. Each case submits "okapi" once; the button is never pressed.
        data class Case(
            val name: String,
            val local: List<MessageSummary> = emptyList(),
            val unsearched: Int = 3,
            val inFolder: Int? = null,
            val mayAsk: Boolean = true,
            val imap: Boolean = true,
            val folder: Long = 7,
            val asks: Boolean,
        )
        val cases =
            listOf(
                Case("nothing found, text unsearched, network allowed", asks = true),
                Case("results already found here", local = listOf(summary(1)), asks = false),
                Case("every text searched", unsearched = 0, asks = false),
                Case("unsearched text only in other folders", inFolder = 0, asks = false),
                Case("metered network under Unmetered only", mayAsk = false, asks = false),
                Case("a JMAP or local account", imap = false, asks = false),
                Case("All inboxes", folder = UNIFIED_FOLDER_ID, asks = false),
            )
        for (case in cases) {
            val core =
                FakeSearch().apply {
                    local = mapOf("okapi" to case.local)
                    everywhere = mapOf("okapi" to case.local)
                    unsearched = mapOf("okapi" to case.unsearched)
                    unsearchedInFolder = case.inFolder
                    mayAskServer = case.mayAsk
                    imap = case.imap
                }
            val vm = SearchViewModel(core, FakeAppSettings(), 1, case.folder)
            scheduler.runCurrent()
            vm.onQueryChange("okapi")
            vm.submit()
            scheduler.runCurrent()
            assertEquals(case.name, if (case.asks) 1 else 0, core.serverAsked)
            assertEquals(case.name, case.asks, vm.state.value.serverSearched)
        }
    }

    @Test
    fun searchTheServerStillAsksWhereTheSearchKeyWouldNot() {
        // #2052: the button remains for asking (again), whatever the network or the results.
        val core =
            FakeSearch().apply {
                local = mapOf("okapi" to listOf(summary(1)))
                server = mapOf("okapi" to listOf(summary(9)))
                mayAskServer = false
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("okapi")
        vm.submit()
        scheduler.runCurrent()
        assertEquals(0, core.serverAsked)
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(1, core.serverAsked)
        assertEquals(listOf(1L, 9L), ids(vm)?.sorted())
    }

    @Test
    fun theSearchKeyAsksTheServerOnceForAQuery() {
        // #2052: once the server answered, submitting the same query again doesn't ask again.
        val core =
            FakeSearch().apply {
                local = mapOf("okapi" to emptyList())
                server = mapOf("okapi" to emptyList())
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("okapi")
        vm.submit()
        scheduler.runCurrent()
        assertEquals(1, core.serverAsked)
        assertTrue(vm.state.value.serverSearched)
        vm.submit()
        scheduler.runCurrent()
        assertEquals(1, core.serverAsked)
    }

    @Test
    fun theSearchKeyAsksOnceEvenWhenTheServerWasNotAsked() {
        // #2052 self-review: the folder left out (asked = false), so serverSearched stays false; the key still
        // doesn't ask again for the query, and a new query may.
        val core =
            FakeSearch().apply {
                local = mapOf("okapi" to emptyList(), "okapi2" to emptyList())
                asked = false
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("okapi")
        vm.submit()
        scheduler.runCurrent()
        assertEquals(1, core.serverAsked)
        assertFalse(vm.state.value.serverSearched)
        vm.submit()
        scheduler.runCurrent()
        assertEquals(1, core.serverAsked)
        vm.onQueryChange("okapi2")
        vm.submit()
        scheduler.runCurrent()
        assertEquals(2, core.serverAsked)
    }

    @Test
    fun aSecondSearchKeyWhileTheServerIsAskedLeavesNoProgressBar() {
        // #2052 review: the second press cancels the first server search and doesn't ask again for the query; nothing
        // may stay "searching the server", which hid the empty state and Search the server.
        val core =
            FakeSearch().apply {
                local = mapOf("okapi" to emptyList())
                serverGate = CompletableDeferred()
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("okapi")
        vm.submit()
        scheduler.runCurrent()
        assertEquals(1, core.serverAsked)
        assertTrue(vm.state.value.searchingServer)
        vm.submit()
        scheduler.runCurrent()
        assertEquals(1, core.serverAsked)
        assertFalse(vm.state.value.searchingServer)
        // The button still asks.
        core.serverGate = null
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(2, core.serverAsked)
        assertFalse(vm.state.value.searchingServer)
    }

    @Test
    fun theSearchKeyAsksAnotherFolderAboutTheSameQuery() {
        // #2052 review: asked once per query and folder; another folder shown is a new one to ask.
        val core = FakeSearch().apply { local = mapOf("okapi" to emptyList()) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("okapi")
        vm.submit()
        scheduler.runCurrent()
        vm.submit()
        scheduler.runCurrent()
        assertEquals(listOf(7L), core.foldersAsked)
        vm.showFolder(8)
        scheduler.runCurrent()
        vm.submit()
        scheduler.runCurrent()
        assertEquals(listOf(7L, 8L), core.foldersAsked)
    }

    @Test
    fun aQueryTypedWhileTheSearchKeyDecidesIsStillUnasked() {
        // #2052 review: the query changed between deciding to ask and asking; the new query isn't marked as asked.
        val core =
            FakeSearch().apply {
                local = mapOf("okapi" to emptyList(), "lunch" to emptyList())
                folderCountGate = CompletableDeferred()
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("okapi")
        vm.submit()
        scheduler.runCurrent()
        assertEquals(0, core.serverAsked)
        vm.onQueryChange("lunch")
        core.folderCountGate?.complete(Unit)
        scheduler.runCurrent()
        assertEquals(1, core.serverAsked)
        assertFalse(vm.state.value.serverAutoAsked)
        assertFalse(vm.state.value.searchingServer)
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        vm.submit()
        scheduler.runCurrent()
        assertEquals(2, core.serverAsked)
    }

    @Test
    fun aFailedSearchOnThisPhoneStillLetsTheSearchKeyAskTheServer() {
        // #2052 review: nothing says what this phone couldn't find, so the key asks, as before #2052, on a network the
        // setting allows; on another, Search the server is offered under the failure (SearchUnsearchedLineTest).
        for (mayAsk in listOf(true, false)) {
            val core =
                FakeSearch().apply {
                    localFailure = SyncErrorKind.BUSY
                    server = mapOf("okapi" to listOf(summary(9)))
                    mayAskServer = mayAsk
                }
            val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
            vm.onQueryChange("okapi")
            vm.submit()
            scheduler.runCurrent()
            assertEquals("may ask: $mayAsk", if (mayAsk) 1 else 0, core.serverAsked)
            assertTrue(vm.state.value.failed)
            if (mayAsk) assertEquals(listOf(9L), ids(vm))
        }
    }

    @Test
    fun theUnsearchedCountIsShownForTheQueryAndFollowsTheIndexing() {
        // #2052: the count for the query searched, for this account; 0 for one with no word (from:, is:unread).
        val core =
            FakeSearch().apply {
                local = mapOf("okapi" to listOf(summary(1)))
                unsearched = mapOf("okapi" to 4, "is:unread" to 0)
                indexing = true
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("okapi")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertEquals(4, vm.state.value.unsearched)
        assertTrue("still indexing", vm.state.value.indexing)
        assertEquals(1L, core.unsearchedAsked.last())
        // The background run indexed a batch (MessagesChanged), then ended.
        core.unsearched = mapOf("okapi" to 1)
        changed(core)
        assertEquals(1, vm.state.value.unsearched)
        core.indexing = false
        assertTrue(core.events.tryEmit(CoreEvent.BackgroundDownloadEnded(1)))
        scheduler.runCurrent()
        assertFalse(vm.state.value.indexing)
        assertEquals(1, vm.state.value.unsearched)
        // Its last batch got the rest: the line goes without leaving the screen.
        core.unsearched = mapOf("okapi" to 0, "is:unread" to 0)
        changed(core)
        assertEquals(0, vm.state.value.unsearched)
        vm.onQueryChange("is:unread")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertEquals(0, vm.state.value.unsearched)
    }

    @Test
    fun theDroppedPartIsReadApartAndNeverSaysItIsBeingIndexed() {
        // #2890: of 5 messages searched without their text, 2 had it dropped for the budget. A running download
        // indexes the 3 still to come; once only dropped text is left, "Getting their text now." would be untrue, so
        // the flag isn't even asked.
        val core =
            FakeSearch().apply {
                local = mapOf("okapi" to listOf(summary(1)))
                unsearched = mapOf("okapi" to 5)
                dropped = mapOf("okapi" to 2)
                indexing = true
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("okapi")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertEquals(5, vm.state.value.unsearched)
        assertEquals(2, vm.state.value.dropped)
        assertTrue("the 3 to come are being indexed", vm.state.value.indexing)
        assertEquals(1L to "okapi", core.droppedAsked.last())
        // The run indexed the rest: only dropped text is left.
        core.unsearched = mapOf("okapi" to 2)
        val asked = core.indexingAsked.size
        changed(core)
        assertEquals(2, vm.state.value.unsearched)
        assertEquals(2, vm.state.value.dropped)
        assertFalse("dropped text isn't indexed", vm.state.value.indexing)
        assertEquals("indexing not asked", asked, core.indexingAsked.size)
        // A count that says more dropped than unsearched (read between two writes) never goes past the whole.
        core.dropped = mapOf("okapi" to 9)
        changed(core)
        assertEquals(2, vm.state.value.dropped)
    }

    @Test
    fun stillIndexingComesFromTheRunsFolderForTheQuery() {
        // #2144: the flag is asked with the account and the query, and only a run that covers a folder with
        // unsearched text for that query makes the line say so: the count shows without it otherwise.
        val core =
            FakeSearch().apply {
                local = mapOf("okapi" to listOf(summary(1)), "lunch" to listOf(summary(2)))
                unsearched = mapOf("okapi" to 4, "lunch" to 2)
                indexing = true
                indexingQueries = setOf("okapi")
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("okapi")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertEquals(4, vm.state.value.unsearched)
        assertTrue("the run covers a folder with it", vm.state.value.indexing)
        assertEquals(1L to "okapi", core.indexingAsked.last())
        vm.onQueryChange("lunch")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertEquals(2, vm.state.value.unsearched)
        assertFalse("the run is for another folder", vm.state.value.indexing)
        assertEquals(1L to "lunch", core.indexingAsked.last())
    }

    @Test
    fun anotherAccountsBackgroundRunEndingChangesNothing() {
        val core =
            FakeSearch().apply {
                local = mapOf("okapi" to listOf(summary(1)))
                indexing = true
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.onQueryChange("okapi")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        val asked = core.unsearchedAsked.size
        core.indexing = false
        assertTrue(core.events.tryEmit(CoreEvent.BackgroundDownloadEnded(2)))
        scheduler.runCurrent()
        assertEquals(asked, core.unsearchedAsked.size)
        assertTrue(vm.state.value.indexing)
    }

    @Test
    fun allInboxesCountsEveryAccount() {
        val core = FakeSearch().apply { everywhere = mapOf("okapi" to listOf(summary(1))) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        vm.onQueryChange("okapi")
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
        assertNull(core.unsearchedAsked.last())
        assertEquals(1, vm.state.value.unsearched)
    }

    /** #481 review: each opening of search is fresh once; the screen coming back for it isn't. */
    @Test
    fun eachOpeningIsFreshOnce() {
        val vm = SearchViewModel(FakeSearch(), FakeAppSettings(), 1, 7)
        assertTrue(vm.claimOpening(1)) // opened
        assertFalse(vm.claimOpening(1)) // back from a result: same opening
        assertTrue(vm.claimOpening(2)) // closed and opened again
        assertFalse(vm.claimOpening(2))
    }

    /** [n] matches, newest first as the core orders them: ids 1 to [n], each a minute older (#2135). */
    private fun matches(n: Int) = (1..n).map { summary(it.toLong(), date = 1_000_000L - it * 60) }

    private fun SearchViewModel.searched(query: String) {
        onQueryChange(query)
        scheduler.advanceTimeBy(300)
        scheduler.runCurrent()
    }

    /** Reads every page as scrolling to the end would, until no more follow (#2135); at most [cap] times. */
    private fun SearchViewModel.scrolledToTheEnd(cap: Int = 20) {
        repeat(cap) {
            if (!state.value.moreResults) return
            loadMore()
            scheduler.runCurrent()
        }
    }

    private fun SearchViewModel.shownIds() = state.value.results?.map { it.id }

    @Test
    fun scrollingReachesTheLastOfSixHundredMatchesAndThenReadsNoMore() {
        // #2135: the 600th match was out of reach behind the 200 limit.
        val all = matches(600)
        val core = FakeSearch().apply { local = mapOf("lun" to all) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.searched("lun")
        assertEquals(all.take(200).map { it.id }, vm.shownIds())
        assertTrue(vm.state.value.moreResults)
        vm.loadMore()
        scheduler.runCurrent()
        // Pages 0 and 1: 400 distinct rows, no gap, no repeat.
        assertEquals(all.take(400).map { it.id }, vm.shownIds())
        vm.scrolledToTheEnd()
        assertEquals(all.map { it.id }, vm.shownIds())
        assertFalse(vm.state.value.moreResults)
        // The third page was full, so one more read found nothing; then none.
        assertEquals(listOf(0, 200, 400, 600), core.pagesRead)
        vm.loadMore()
        scheduler.runCurrent()
        assertEquals(4, core.pagesRead.size)
    }

    @Test
    fun aShortPageEndsTheResultsAtEveryBoundary() {
        // #2135: a page shorter than 200 is the last; exactly 200 (or 400...) costs one empty read.
        for (n in listOf(0, 1, 199, 200, 201, 399, 400, 500, 501, 1000)) {
            val all = matches(n)
            val core = FakeSearch().apply { local = mapOf("lun" to all) }
            val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
            vm.searched("lun")
            vm.scrolledToTheEnd()
            assertEquals("$n", all.map { it.id }, vm.shownIds())
            assertEquals("$n", (0..n / 200).map { it * 200 }, core.pagesRead)
            assertFalse("$n", vm.state.value.moreResults)
        }
    }

    @Test
    fun everyAccountsSearchPagesToo() {
        val all = matches(450)
        val core = FakeSearch().apply { everywhere = mapOf("lun" to all) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, UNIFIED_FOLDER_ID)
        vm.searched("lun")
        assertEquals(200, vm.shownIds()?.size)
        vm.scrolledToTheEnd()
        assertEquals(all.map { it.id }, vm.shownIds())
        assertEquals(listOf(0, 200, 400), core.pagesRead)
    }

    @Test
    fun aPageReadShowsProgressAndALatePageOfTheLastQueryIsDropped() {
        // #2135: a new query starts at its first page; the last query's page, answered late, isn't added to it.
        val gate = CompletableDeferred<Unit>()
        val core =
            FakeSearch().apply {
                local = mapOf("lun" to matches(600), "tea" to listOf(summary(9_001)))
                pageGate = gate
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.searched("lun")
        vm.loadMore()
        scheduler.runCurrent()
        assertTrue(vm.state.value.loadingMore)
        // A second ask while one is read reads nothing more.
        vm.loadMore()
        scheduler.runCurrent()
        assertEquals(listOf(0, 200), core.pagesRead)
        vm.searched("tea")
        assertEquals(listOf(9_001L), vm.shownIds())
        assertFalse(vm.state.value.moreResults)
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals(listOf(9_001L), vm.shownIds())
        assertFalse(vm.state.value.loadingMore)
        assertEquals(1, vm.state.value.localRead)
    }

    @Test
    fun aFailedPageSaysSoKeepsTheRowsAndTryAgainReadsIt() {
        // #2135: never the end of the results for a page that failed.
        val all = matches(300)
        val core = FakeSearch().apply { local = mapOf("lun" to all) }
        core.laterPagesFail = true
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        vm.searched("lun")
        vm.loadMore()
        scheduler.runCurrent()
        assertTrue(vm.state.value.moreFailed)
        assertFalse(vm.state.value.loadingMore)
        assertEquals(all.take(200).map { it.id }, vm.shownIds())
        // Scrolling doesn't ask again by itself: the row's Try again does.
        vm.loadMore()
        scheduler.runCurrent()
        assertEquals(listOf(0, 200), core.pagesRead)
        core.laterPagesFail = false
        vm.retryMore()
        scheduler.runCurrent()
        assertFalse(vm.state.value.moreFailed)
        assertEquals(all.map { it.id }, vm.shownIds())
        assertFalse(vm.state.value.moreResults)
    }

    @Test
    fun aChangeSearchesAgainWithoutLosingThePagesRead() {
        // #2135: a sync's refresh reads as many rows as are shown, not only the first page.
        val all = matches(700)
        val core = FakeSearch().apply { local = mapOf("lun" to all) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        vm.searched("lun")
        vm.loadMore()
        scheduler.runCurrent()
        assertEquals(400, vm.shownIds()?.size)
        // One of the shown rows left: the refresh reads up to the 400th again, so the rows shift up by one.
        core.local = mapOf("lun" to all.filter { it.id != 5L })
        core.pagesRead.clear()
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(7)))
        scheduler.advanceTimeBy(RESULTS_REFRESH_MS + 1)
        scheduler.runCurrent()
        assertEquals(listOf(0, 200), core.pagesRead)
        assertEquals(all.filter { it.id != 5L }.take(400).map { it.id }, vm.shownIds())
        vm.scrolledToTheEnd()
        assertEquals(all.filter { it.id != 5L }.map { it.id }, vm.shownIds())
    }

    /** A search for "lun" paged to [pages] pages of [all], the list reporting [onScreen] as its last visible row. */
    private fun deepPaged(
        core: FakeSearch,
        pages: Int,
        onScreen: Int,
    ): SearchViewModel {
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        vm.searched("lun")
        repeat(pages - 1) {
            vm.loadMore()
            scheduler.runCurrent()
        }
        assertEquals(pages * 200, vm.state.value.localRead)
        vm.onShown(onScreen)
        return vm
    }

    @Test
    fun aRefreshAfterDeepPagingReadsOnlyWhatIsOnScreenAndOnePageMore() {
        // #2176: ten pages were read again, one after the other, on every event.
        val all = matches(2_500)
        val core = FakeSearch().apply { local = mapOf("lun" to all) }
        val vm = deepPaged(core, pages = 10, onScreen = 50)
        core.local = mapOf("lun" to all.filter { it.id != 5L })
        core.pagesRead.clear()
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(7)))
        scheduler.advanceTimeBy(RESULTS_REFRESH_MS + 1)
        scheduler.runCurrent()
        // ceil(51 / 200) + 1 pages, as literals.
        assertEquals(listOf(0, 200), core.pagesRead)
        assertEquals(all.filter { it.id != 5L }.take(400).map { it.id }, vm.shownIds())
        assertEquals(400, vm.state.value.localRead)
        assertTrue(vm.state.value.moreResults)
        // Scrolling on reads the rest again.
        vm.loadMore()
        scheduler.runCurrent()
        assertEquals(600, vm.state.value.localRead)
    }

    @Test
    fun aRefreshWithTheRowsDeepOnScreenStillReadsThemAll() {
        // #2176: the list stays where the user is: what is on screen is read, with a page past it.
        val all = matches(2_500)
        val core = FakeSearch().apply { local = mapOf("lun" to all) }
        val vm = deepPaged(core, pages = 10, onScreen = 1_650)
        core.pagesRead.clear()
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(7)))
        scheduler.advanceTimeBy(RESULTS_REFRESH_MS + 1)
        scheduler.runCurrent()
        assertEquals((0..1_800 step 200).toList(), core.pagesRead)
        assertEquals(all.take(2_000).map { it.id }, vm.shownIds())
    }

    @Test
    fun aBurstOfEventsAfterDeepPagingEndsWithTheCoresFinalList() {
        // #2176: a row deleted and one newly matching during a burst of events.
        val all = matches(2_500)
        val core = FakeSearch().apply { local = mapOf("lun" to all) }
        val vm = deepPaged(core, pages = 10, onScreen = 30)
        core.pagesRead.clear()
        var final = all
        repeat(20) { n ->
            if (n == 5) final = final.filter { it.id != 7L }
            if (n == 10) final = listOf(summary(9_000L, date = 2_000_000L)) + final
            core.local = mapOf("lun" to final)
            assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(7)))
            scheduler.advanceTimeBy(100)
            scheduler.runCurrent()
        }
        scheduler.advanceTimeBy(RESULTS_REFRESH_MS + 1)
        scheduler.runCurrent()
        assertEquals(final.take(400).map { it.id }, vm.shownIds())
        assertTrue(9_000L in vm.shownIds().orEmpty())
        assertFalse(7L in vm.shownIds().orEmpty())
        // The events came faster than the half second: one refresh read two pages.
        assertEquals(listOf(0, 200), core.pagesRead)
    }

    @Test
    fun aRefreshReadsAsFarAsTheListIsScrolledWhileItReads() {
        // #3166: the bound was taken before the read; a fling to row 1,500 during it set 400 rows under the user.
        val all = matches(2_500)
        val core = FakeSearch().apply { local = mapOf("lun" to all) }
        val vm = deepPaged(core, pages = 10, onScreen = 50)
        val gate = CompletableDeferred<Unit>()
        core.pageGate = gate
        core.pagesRead.clear()
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(7)))
        scheduler.advanceTimeBy(RESULTS_REFRESH_MS + 1)
        scheduler.runCurrent()
        assertEquals(listOf(0, 200), core.pagesRead)
        vm.onShown(1_500)
        gate.complete(Unit)
        scheduler.runCurrent()
        // The read goes on to the row on screen and a page past it.
        assertEquals((0..1_600 step 200).toList(), core.pagesRead)
        assertEquals(all.take(1_800).map { it.id }, vm.shownIds())
        assertEquals(1_800, vm.state.value.localRead)
        assertTrue(vm.state.value.moreResults)
    }

    @Test
    fun aRefreshTheListScrolledPastAfterItReadIsReadAgainAsFarAsItNowShows() {
        // #3166: the fling lands after the last page, while the drafts are read.
        val all = matches(2_500)
        val core = FakeSearch().apply { local = mapOf("lun" to all) }
        val vm = deepPaged(core, pages = 10, onScreen = 50)
        val gate = CompletableDeferred<Unit>()
        core.draftsGates += gate
        core.pagesRead.clear()
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(7)))
        scheduler.advanceTimeBy(RESULTS_REFRESH_MS + 1)
        scheduler.runCurrent()
        assertEquals(listOf(0, 200), core.pagesRead)
        vm.onShown(1_500)
        gate.complete(Unit)
        scheduler.runCurrent()
        // The 400 rows aren't set under the user; they are read again as far as the list now shows.
        assertEquals(listOf(0, 200) + (0..1_600 step 200).toList(), core.pagesRead)
        assertEquals(all.take(1_800).map { it.id }, vm.shownIds())
        assertEquals(1_800, vm.state.value.localRead)
    }

    @Test
    fun aRefreshIsReadAgainOnceHoweverFarTheListScrolls() {
        // #3166 self-review: scrolling on during each read again would read from the first page every time. #3231:
        // nor is the read again set short of where the list now is; it reads on from where it stopped.
        val all = matches(2_500)
        val core = FakeSearch().apply { local = mapOf("lun" to all) }
        val vm = deepPaged(core, pages = 10, onScreen = 50)
        val first = CompletableDeferred<Unit>()
        val second = CompletableDeferred<Unit>()
        core.draftsGates += first
        core.draftsGates += second
        core.pagesRead.clear()
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(7)))
        scheduler.advanceTimeBy(RESULTS_REFRESH_MS + 1)
        scheduler.runCurrent()
        vm.onShown(1_500)
        first.complete(Unit)
        scheduler.runCurrent()
        vm.onShown(1_950)
        second.complete(Unit)
        scheduler.runCurrent()
        // The read again reads on from row 1,800, not from the first page, and the rows to 1,950 stay listed.
        assertEquals(listOf(0, 200) + (0..1_800 step 200).toList(), core.pagesRead)
        assertEquals(2_000, vm.state.value.localRead)
        assertEquals(2_000, vm.shownIds()?.size)
        assertEquals(all.take(2_000).map { it.id }, vm.shownIds()?.take(2_000))
        assertTrue(vm.state.value.moreResults)
        vm.loadMore()
        scheduler.runCurrent()
        assertEquals(2_200, vm.state.value.localRead)
    }

    @Test
    fun aQueryTypedDuringARefreshEndsItsReadAfterThePage() {
        // #3228 review: typing reset the bound to all that was paged in, so the refresh read every page, then its
        // rows were dropped for the new query.
        val all = matches(2_500)
        val core = FakeSearch().apply { local = mapOf("lun" to all) }
        val vm = deepPaged(core, pages = 10, onScreen = 50)
        val gate = CompletableDeferred<Unit>()
        core.pageGate = gate
        core.pagesRead.clear()
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(7)))
        scheduler.advanceTimeBy(RESULTS_REFRESH_MS + 1)
        scheduler.runCurrent()
        assertEquals(listOf(0, 200), core.pagesRead)
        vm.onQueryChange("lunch")
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals(listOf(0, 200), core.pagesRead)
    }

    @Test
    fun aLetterTypedAndDeletedDuringARefreshKeepsTheRowsPagedIn() {
        // #3228 self-review: the read cut short by the letter was set once the query was the same again.
        val all = matches(2_500)
        val core = FakeSearch().apply { local = mapOf("lun" to all) }
        val vm = deepPaged(core, pages = 10, onScreen = 50)
        val gate = CompletableDeferred<Unit>()
        core.pageGate = gate
        core.pagesRead.clear()
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(7)))
        scheduler.advanceTimeBy(RESULTS_REFRESH_MS + 1)
        scheduler.runCurrent()
        // Typed and deleted before the page comes in (#3228 review): the read is cut short all the same.
        vm.onQueryChange("lunc")
        vm.onQueryChange("lun")
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals(listOf(0, 200), core.pagesRead)
        assertEquals(2_000, vm.state.value.localRead)
        assertEquals(2_000, vm.shownIds()?.size)
    }

    @Test
    fun aSpaceTypedDuringARefreshKeepsItsBound() {
        // #3228 self-review: a space reset the bound to all that was paged in, as the query stayed the same.
        val all = matches(2_500)
        val core = FakeSearch().apply { local = mapOf("lun" to all) }
        val vm = deepPaged(core, pages = 10, onScreen = 50)
        val gate = CompletableDeferred<Unit>()
        core.pageGate = gate
        core.pagesRead.clear()
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(7)))
        scheduler.advanceTimeBy(RESULTS_REFRESH_MS + 1)
        scheduler.runCurrent()
        vm.onQueryChange("lun ")
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals(listOf(0, 200), core.pagesRead)
    }

    @Test
    fun aServerAnswerTheListScrolledPastWhileItReadKeepsTheRowsOnScreen() {
        // #3166: the same during the local read that follows the server's answer.
        val all = matches(2_500)
        val core =
            FakeSearch().apply {
                local = mapOf("lun" to all)
                server = mapOf("lun" to listOf(summary(9_000L, date = 2_000_000L)))
            }
        val vm = deepPaged(core, pages = 10, onScreen = 1_500)
        // The local search first, as deep as the list shows, then the server's answer held until it is done. The
        // list is scrolled back up meanwhile, so the read after the answer begins short, and down again as it reads.
        val answer = CompletableDeferred<Unit>()
        core.serverGate = answer
        vm.searchServer()
        scheduler.runCurrent()
        assertEquals(1_800, vm.state.value.localRead)
        vm.onShown(50)
        val gate = CompletableDeferred<Unit>()
        core.pageGate = gate
        core.pagesRead.clear()
        answer.complete(Unit)
        scheduler.runCurrent()
        assertEquals(listOf(0, 200), core.pagesRead)
        vm.onShown(1_500)
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals((0..1_600 step 200).toList(), core.pagesRead)
        val shown = vm.shownIds().orEmpty()
        assertEquals(9_000L, shown.first())
        assertEquals(all.take(1_800).map { it.id }, shown.drop(1))
        assertEquals(1_800, vm.state.value.localRead)
        assertEquals(listOf(9_000L), vm.state.value.serverIds)
    }

    @Test
    fun aRefreshThatEndsOnAFullPageWithNothingAfterEndsTheResults() {
        // #2176 tricky input: 400 rows, exactly two pages; after the refresh the next page is empty.
        val all = matches(400)
        val core = FakeSearch().apply { local = mapOf("lun" to all) }
        val vm = deepPaged(core, pages = 2, onScreen = 10)
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(7)))
        scheduler.advanceTimeBy(RESULTS_REFRESH_MS + 1)
        scheduler.runCurrent()
        assertEquals(400, vm.state.value.localRead)
        vm.loadMore()
        scheduler.runCurrent()
        assertFalse(vm.state.value.moreResults)
        assertEquals(all.map { it.id }, vm.shownIds())
    }

    @Test
    fun aPageShiftedByASyncListsEachMessageOnce() {
        // #2135: a message arriving between two pages pushes the last row of one into the next.
        val shown = matches(3)
        val page = listOf(shown.last(), summary(4, date = 1_000_000L - 4 * 60))
        assertEquals(listOf(1L, 2L, 3L, 4L), appendPage(shown, page).map { it.id })
    }

    @Test
    fun aServerMatchStaysListedOnceInOrderAsPagesAreAdded() {
        // #2135: the server matched one message on this phone past the first page (id 250, so listed among the
        // first 200 by its date), one never downloaded before (id 5_000, between rows 300 and 301), and another copy
        // (id 9_000) of the 350th. Scrolling lists each message once, newest first: the copy leaves when the page
        // holding the 350th is read (self-review).
        val all = matches(400)
        val stored = summary(5_000, date = 1_000_000L - 300 * 60 - 30)
        val copy = summary(9_000, date = all[349].date)
        val core =
            FakeSearch().apply {
                local = mapOf("lun" to all)
                afterServer = mapOf("lun" to (all + stored).sortedByDescending { it.date })
                server = mapOf("lun" to listOf(all[249], stored, copy))
                copyOf = mapOf(9_000L to 350L)
            }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        vm.searched("lun")
        vm.searchServer()
        scheduler.runCurrent()
        assertTrue(9_000L in vm.shownIds().orEmpty())
        vm.scrolledToTheEnd()
        val want = (all + stored).sortedByDescending { it.date }.map { it.id }
        assertEquals(want, vm.shownIds())
    }

    @Test
    fun aPageAddedWhileARefreshReadsStays() {
        // #2135 self-review: a refresh that read one page while the next was added doesn't put back the shorter list.
        val all = matches(500)
        val gate = CompletableDeferred<Unit>()
        val core = FakeSearch().apply { local = mapOf("lun" to all) }
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        vm.searched("lun")
        // The refresh's read of the first page waits; the next page is added meanwhile.
        core.firstPageGate = gate
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(7)))
        scheduler.advanceTimeBy(RESULTS_REFRESH_MS + 1)
        scheduler.runCurrent()
        core.firstPageGate = null
        vm.loadMore()
        scheduler.runCurrent()
        assertEquals(400, vm.shownIds()?.size)
        gate.complete(Unit)
        scheduler.runCurrent()
        assertEquals(all.take(400).map { it.id }, vm.shownIds())
        assertEquals(400, vm.state.value.localRead)
    }

    /** A server search for "lun" over 500 local matches, its answer held while the next page is added. */
    private fun serverAnswerHeldWhileAPageIsAdded(core: FakeSearch): SearchViewModel {
        val all = matches(500)
        val stored = summary(5_000, date = 2_000_000L)
        core.local = mapOf("lun" to all)
        core.afterServer = mapOf("lun" to listOf(stored) + all)
        core.server = mapOf("lun" to listOf(stored))
        val vm = SearchViewModel(core, FakeAppSettings(), 1, 7)
        scheduler.runCurrent()
        vm.searched("lun")
        assertEquals(200, vm.shownIds()?.size)
        return vm
    }

    @Test
    fun theServersMatchesStayListedWhenTheReadAfterAPageAddedFails() {
        // #2135 self-review: a page added while the server's answer was merged makes the local search read again;
        // when that read fails, the server's matches are listed all the same, with every row read.
        val core = FakeSearch()
        val vm = serverAnswerHeldWhileAPageIsAdded(core)
        val gate = CompletableDeferred<Unit>()
        core.matchesGate = gate
        vm.searchServer()
        scheduler.runCurrent()
        vm.loadMore()
        scheduler.runCurrent()
        core.localFailure = SyncErrorKind.STORAGE
        gate.complete(Unit)
        scheduler.runCurrent()
        assertTrue(vm.state.value.serverSearched)
        // The stored match moved every later row down one, so the added page began with one already listed.
        assertEquals(listOf(5_000L) + (1..399L), vm.shownIds())
    }

    @Test
    fun aPageAddedWhileTheServersMatchesMergeAfterAFailedReadStays() {
        // #2135 self-review: the local search failed, so the answer goes into the rows listed; a page added while it
        // was merged stays, rather than the list going back to the rows listed when it began.
        val core = FakeSearch()
        val vm = serverAnswerHeldWhileAPageIsAdded(core)
        val gate = CompletableDeferred<Unit>()
        core.matchesGate = gate
        core.firstPageFails = true
        vm.searchServer()
        scheduler.runCurrent()
        vm.loadMore()
        scheduler.runCurrent()
        gate.complete(Unit)
        scheduler.runCurrent()
        // The stored match moved every later row down one, so the added page began with one already listed.
        assertEquals(listOf(5_000L) + (1..399L), vm.shownIds())
        assertEquals(400, vm.state.value.localRead)
    }
}
