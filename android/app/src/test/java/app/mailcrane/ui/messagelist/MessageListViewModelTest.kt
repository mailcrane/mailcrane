package app.mailcrane.ui.messagelist

import app.mailcrane.R
import app.mailcrane.core.AccountSyncFailure
import app.mailcrane.core.ActionFailure
import app.mailcrane.core.ActionKind
import app.mailcrane.core.BlockApplied
import app.mailcrane.core.BlockCandidate
import app.mailcrane.core.BlockChoice
import app.mailcrane.core.BlockFailure
import app.mailcrane.core.BlockUndone
import app.mailcrane.core.BlockedEntry
import app.mailcrane.core.BlockedSenderKind
import app.mailcrane.core.BulkApplied
import app.mailcrane.core.BulkSelection
import app.mailcrane.core.BulkUndo
import app.mailcrane.core.ColourFlag
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.MessageAction
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.core.ServerSearchResult
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.ThreadSummary
import app.mailcrane.core.UNDO_WINDOW_MS
import app.mailcrane.core.UNIFIED_FOLDER_ID
import app.mailcrane.core.UnifiedSyncReport
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.settings.GatedAppSettings
import app.mailcrane.settings.SwipeAction
import app.mailcrane.ui.components.UndoClock
import app.mailcrane.ui.components.first
import app.mailcrane.ui.components.taken
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.take
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

private const val FOLDER = 7L

/** A test clock for Undo windows: [now] is whatever the test sets. */
internal class TestUndoClock(
    var now: Long = 0,
) : UndoClock {
    override fun now(): Long = now
}

/** The bulk action's offer on screen, Undo or "deleted for good". */
private fun MessageListViewModel.bulkOffer(): BulkUndoOffer = undoOffer.value as BulkUndoOffer

private fun threadCounts(vm: MessageListViewModel): List<UInt> =
    vm.state.value.threads
        .map { it.messageCount }

private fun summary(id: Long) =
    MessageSummary(
        priority = Priority.NORMAL,
        id = id,
        fromName = "Ana",
        fromAddr = "ana@example.org",
        subject = "Message $id",
        snippet = "Hello",
        date = id,
        isSeen = false,
        isFlagged = false,
        hasAttachments = false,
    )

private fun applied(
    choices: List<BlockChoice>,
    waking: UInt = 0u,
) = BlockApplied(
    accountIds = choices.map { it.accountId }.distinct(),
    messageIds = choices.flatMap { it.messageIds },
    added = choices.map { BlockedEntry(it.accountId, it.kind, it.value) },
    skippedWaking = waking,
)

private val ANN = BlockCandidate(1, "ann@example.org", "ann@example.org", "example.org", "example.org", listOf(3L, 2L))
private val BOB = BlockCandidate(1, "bob@example.com", "bob@example.com", "example.com", "example.com", listOf(1L))
private val BLOCK_ANN = BlockChoice(1, BlockedSenderKind.ADDRESS, "ann@example.org", listOf(3L, 2L))
private val BLOCK_BOBS = BlockChoice(1, BlockedSenderKind.DOMAIN, "example.com", listOf(1L))

/** A folder of [stored] messages (newest = highest id) and [onServer] more that `loadOlder` can fetch. */
private class FakeMailbox(
    stored: Int,
    var onServer: Int = 0,
) : MailboxCore {
    var messages: List<MessageSummary> = (stored downTo 1).map { summary(it.toLong()) }
    override val events = MutableSharedFlow<CoreEvent>(extraBufferCapacity = 16)
    var syncCalls = 0
    var loadOlderCalls = 0
    var syncGate: CompletableDeferred<Unit>? = null
    var loadOlderGate: CompletableDeferred<Unit>? = null

    /** When set, `loadOlder` fails with it, after [loadOlderGate] (#2172). */
    var loadOlderFailure: SyncErrorKind? = null
    var syncFailure: SyncErrorKind? = null
    var listFailure: SyncErrorKind? = null

    /** #1447: whether the core still stores the folder. */
    var folderStored = true

    override suspend fun folderExists(folderId: Long): Boolean = folderStored

    var rowsRead = 0
    var threads: List<ThreadSummary> = emptyList()
    var unified: List<MessageSummary> = emptyList()
    var unifiedSyncs = 0

    /** #262: accounts with a "colours are kept on this phone" notice still to show, and those shown. */
    var pendingNotices: List<Long> = emptyList()
    val noticesShown = mutableListOf<Long>()

    override suspend fun pendingColourNotices(): List<Long> = pendingNotices

    override suspend fun colourNoticeShown(accountId: Long) {
        noticesShown += accountId
        pendingNotices = pendingNotices - accountId
    }

    override suspend fun listUnifiedInbox(
        offset: Int,
        limit: Int,
    ): List<MessageSummary> = unified.drop(offset).take(limit)

    var unifiedReport = UnifiedSyncReport()

    override suspend fun syncUnifiedInbox(): UnifiedSyncReport {
        unifiedSyncs++
        return unifiedReport
    }

    var threadReads = 0

    /** The limit of each conversation read, in order (#2134). */
    val threadLimits = mutableListOf<Int>()

    /** Runs as the conversations are read, after the messages (#1198). */
    var onListThreads: () -> Unit = {}

    /** Holds the next conversation read, which returns the conversations as they were when it began (#1198). */
    var threadGate: CompletableDeferred<Unit>? = null

    /** Fails each conversation read with this, after [threadGate]. */
    var threadFailure: SyncErrorKind? = null

    override suspend fun listThreads(
        folderId: Long,
        offset: Int,
        limit: Int,
    ): List<ThreadSummary> {
        assertTrue("the core caps a page at 500", limit <= 500)
        threadReads++
        threadLimits += limit
        onListThreads()
        val listed = threads
        threadGate?.let {
            threadGate = null
            it.await()
        }
        threadFailure?.let { throw SyncFailure.Failed(it) }
        return listed.drop(offset).take(limit)
    }

    override suspend fun listMessages(
        folderId: Long,
        offset: Int,
        limit: Int,
    ): List<MessageSummary> {
        assertEquals(FOLDER, folderId)
        assertTrue("the core caps a page at 500", limit <= 500)
        listFailure?.let { throw SyncFailure.Failed(it) }
        return messages.drop(offset).take(limit).also { rowsRead += it.size }
    }

    override suspend fun syncFolder(folderId: Long) {
        syncCalls++
        syncGate?.await()
        syncFailure?.let { throw SyncFailure.Failed(it) }
    }

    override suspend fun loadOlder(
        folderId: Long,
        count: Int,
    ): Int {
        loadOlderCalls++
        loadOlderGate?.await()
        loadOlderFailure?.let { throw SyncFailure.Failed(it) }
        val n = minOf(count, onServer)
        val oldest = messages.minOfOrNull { it.id } ?: 1L
        messages = messages + (1..n).map { summary(oldest - it) }
        onServer -= n
        return n
    }

    override suspend fun refreshFolders(accountId: Long): Long? = FOLDER

    override suspend fun listFolders(accountId: Long): List<FolderSummary> = accountFolders

    val swiped = mutableListOf<Pair<MessageAction, Boolean>>()
    var actionFailure: ActionFailure? = null
    var undoResult = true

    override suspend fun swipeAction(
        messageId: Long,
        action: MessageAction,
        undoable: Boolean,
    ) {
        actionFailure?.let { throw it }
        during()
        swiped += action to undoable
    }

    override suspend fun searchMessages(
        accountId: Long,
        folderId: Long?,
        query: String,
        limit: Int,
        offset: Int,
    ) = emptyList<app.mailcrane.core.MessageSummary>()

    override suspend fun searchServer(
        folderId: Long,
        query: String,
    ) = ServerSearchResult(false, 0u, emptyList())

    /** The messages Undo was asked for. */
    val undoAsked = mutableListOf<Long>()

    override suspend fun undoAction(messageId: Long): Boolean {
        undoAsked += messageId
        return undoResult
    }

    /** Runs inside every action call, as time passing in a slow one (#679 review). */
    var during: () -> Unit = {}
    val bulkCalls = mutableListOf<Triple<BulkSelection, MessageAction, Boolean>>()
    var deletedForGood = false
    var skippedWaking = 0u

    override suspend fun bulkAction(
        selection: BulkSelection,
        action: MessageAction,
        undoable: Boolean,
    ): BulkApplied {
        actionFailure?.let { throw it }
        during()
        bulkCalls += Triple(selection, action, undoable)
        // A conversation row stands for its messages: here, thread n holds message n * 10.
        return BulkApplied(
            listOf(1L),
            selection.messageIds + selection.threadIds.map { it * 10 },
            deletedForGood,
            skippedWaking,
        )
    }

    /** #3025: what "Block sender" offers and answers. */
    var candidates: List<BlockCandidate> = emptyList()
    val candidateReads = mutableListOf<BulkSelection>()
    var candidateGate: CompletableDeferred<Unit>? = null
    val blockCalls = mutableListOf<List<BlockChoice>>()
    var blockFailure: BlockFailure? = null
    var blockGate: CompletableDeferred<Unit>? = null
    var blockWaking = 0u
    val undoBlockCalls = mutableListOf<BlockApplied>()
    var undoBlockResult = BlockUndone(BulkUndo(1u, 0u))
    var undoBlockFailure: BlockFailure? = null

    override suspend fun blockCandidates(selection: BulkSelection): List<BlockCandidate> {
        candidateReads += selection
        val answer = candidates
        candidateGate?.await()
        return answer
    }

    override suspend fun blockSenders(choices: List<BlockChoice>): BlockApplied {
        blockCalls += choices
        blockGate?.await()
        blockFailure?.let { throw it }
        return applied(choices, blockWaking)
    }

    override suspend fun undoBlock(applied: BlockApplied): BlockUndone {
        undoBlockCalls += applied
        undoBlockFailure?.let { throw it }
        return undoBlockResult
    }

    val undoBulkCalls = mutableListOf<List<Long>>()
    var undoBulkResult = BulkUndo(0u, 0u)

    override suspend fun undoBulk(messageIds: List<Long>): BulkUndo {
        undoBulkCalls += messageIds
        return undoBulkResult
    }

    var accountFolders: List<FolderSummary> = emptyList()
    var forGood = 0

    /** Holds the count back until completed, as a slow database would (#579). */
    var countGate: CompletableDeferred<Unit>? = null

    override suspend fun countDeletedForGood(selection: BulkSelection): Int {
        countGate?.await()
        actionFailure?.let { throw it }
        return forGood
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class MessageListViewModelTest {
    private val main = UnconfinedTestDispatcher()

    @Before
    fun setUp() = Dispatchers.setMain(main)

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun showsFirstPageNewestFirstAndSyncsOnOpen() {
        val core = FakeMailbox(stored = 120)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        val state = vm.state.value
        assertFalse(state.isLoading)
        assertFalse(state.isRefreshing)
        assertEquals(MessageListViewModel.PAGE_SIZE, state.messages.size)
        assertEquals(120L, state.messages.first().id)
        assertEquals(1, core.syncCalls)
    }

    @Test
    fun refreshShowsProgressUntilSyncFinishes() {
        val core = FakeMailbox(stored = 3)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        val gate = CompletableDeferred<Unit>()
        core.syncGate = gate
        vm.refresh()
        assertTrue(vm.state.value.isRefreshing)
        vm.refresh() // ignored while one is running
        assertEquals(2, core.syncCalls)
        gate.complete(Unit)
        assertFalse(vm.state.value.isRefreshing)
    }

    @Test
    fun failedRefreshStopsProgressAndReportsTheError() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            core.syncFailure = SyncErrorKind.NETWORK
            vm.refresh()
            assertFalse(vm.state.value.isRefreshing)
            assertEquals(SyncErrorKind.NETWORK, vm.errors.first())
            assertEquals(3, vm.state.value.messages.size)
        }

    @Test
    fun aBusyDatabaseIsNotReportedAsAnError() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            // Another sync was saving at the same time (issue #282): no snackbar.
            core.syncFailure = SyncErrorKind.BUSY
            vm.refresh()
            assertFalse(vm.state.value.isRefreshing)
            // The next real failure is the first error anyone sees.
            core.syncFailure = SyncErrorKind.NETWORK
            vm.refresh()
            assertEquals(SyncErrorKind.NETWORK, vm.errors.first())
        }

    @Test
    fun aFolderDeletedOnTheServerIsNotReportedAsAnError() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            // The core removed the folder (#1447); the drawer leaves it on the FolderChanged that follows.
            core.syncFailure = SyncErrorKind.NOT_FOUND
            core.folderStored = false
            vm.refresh()
            assertFalse(vm.state.value.isRefreshing)
            // The next real failure is the first error anyone sees.
            core.syncFailure = SyncErrorKind.NETWORK
            vm.refresh()
            assertEquals(SyncErrorKind.NETWORK, vm.errors.first())
        }

    @Test
    fun aNotFoundForAFolderStillStoredIsShown() =
        runTest {
            // JMAP answers NOT_FOUND for a folder with no mailbox and keeps it (#1447 review): the refresh
            // failed, so it says so.
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            core.syncFailure = SyncErrorKind.NOT_FOUND
            core.folderStored = true
            vm.refresh()
            assertEquals(SyncErrorKind.NOT_FOUND, vm.errors.first())
            assertFalse(vm.state.value.isRefreshing)
        }

    @Test
    fun onlyBusyAndAFolderGoneAreKeptQuietAfterASync() {
        assertFalse(shownAfterSyncFailure(SyncErrorKind.BUSY, folderGone = false))
        assertFalse(shownAfterSyncFailure(SyncErrorKind.NOT_FOUND, folderGone = true))
        assertTrue(shownAfterSyncFailure(SyncErrorKind.NOT_FOUND, folderGone = false))
        SyncErrorKind.entries
            .filter { it != SyncErrorKind.BUSY && it != SyncErrorKind.NOT_FOUND }
            .forEach { assertTrue(it.name, shownAfterSyncFailure(it, folderGone = true)) }
    }

    @Test
    fun scrollingShowsMoreStoredMessagesBeforeAskingTheServer() {
        val core = FakeMailbox(stored = 120, onServer = 100)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        vm.loadMore()
        assertEquals(100, vm.state.value.messages.size)
        assertEquals(0, core.loadOlderCalls)
        vm.loadMore()
        assertEquals(120, vm.state.value.messages.size)
        assertEquals(0, core.loadOlderCalls)
        vm.loadMore()
        assertEquals(1, core.loadOlderCalls)
        assertEquals(170, vm.state.value.messages.size)
    }

    @Test
    fun loadOlderIsCalledOncePerPageWhileOneIsRunning() {
        val core = FakeMailbox(stored = 10, onServer = 100)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        val gate = CompletableDeferred<Unit>()
        core.loadOlderGate = gate
        vm.loadMore()
        vm.loadMore()
        vm.loadMore()
        assertTrue(vm.state.value.isLoadingOlder)
        assertEquals(1, core.loadOlderCalls)
        gate.complete(Unit)
        assertFalse(vm.state.value.isLoadingOlder)
        assertEquals(60, vm.state.value.messages.size)
    }

    /**
     * #2172: asks as the list's end does once each read ends: until the folder's end, every one of the fixture's
     * messages. At most [cap] asks.
     */
    private fun MessageListViewModel.askedUntilTheEnd(cap: Int = 40) {
        repeat(cap) {
            if (state.value.endReached) return
            loadMore()
        }
    }

    @Test
    fun newMailWhileOlderMailLoadsLeavesNoGap() {
        // #2172: 50 stored, 200 more on the server; a new message arrives while the first older page loads.
        val core = FakeMailbox(stored = 50, onServer = 200)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        val gate = CompletableDeferred<Unit>()
        core.loadOlderGate = gate
        vm.loadMore()
        assertTrue(vm.state.value.isLoadingOlder)
        core.messages = listOf(summary(1_000)) + core.messages
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(FOLDER)))
        // An ask while the load runs is dropped; the list asks again as it ends.
        vm.loadMore()
        assertEquals(1, core.loadOlderCalls)
        core.loadOlderGate = null
        gate.complete(Unit)
        assertFalse(vm.state.value.isLoadingOlder)
        vm.askedUntilTheEnd()
        assertEquals(251, vm.state.value.messages.size)
        val shown = vm.state.value.messages
        assertEquals(1_000L, shown.first().id)
        assertEquals(core.messages.map { it.id }, shown.map { it.id })
    }

    @Test
    fun newMailJustBeforeOlderMailLoadsLeavesNoGap() {
        // #2172: the reload after new mail ends first, then the load: the same messages in the end.
        val core = FakeMailbox(stored = 50, onServer = 200)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        core.messages = listOf(summary(1_001), summary(1_000)) + core.messages
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(FOLDER)))
        assertEquals(50, vm.state.value.messages.size)
        vm.askedUntilTheEnd()
        val shown = vm.state.value.messages
        assertEquals(252, shown.size)
        assertEquals(core.messages.map { it.id }, shown.map { it.id })
    }

    @Test
    fun aFailedOlderLoadIsMarkedUntilTheNextLoad() {
        // #2172: the list's end doesn't ask again by itself after a failure (no retries while offline); scrolling
        // back to it asks, and a load that works clears the mark.
        val core = FakeMailbox(stored = 10, onServer = 100)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        core.loadOlderFailure = SyncErrorKind.NETWORK
        vm.loadMore()
        assertTrue(vm.state.value.olderFailed)
        assertFalse(vm.state.value.isLoadingOlder)
        assertFalse(vm.state.value.endReached)
        core.loadOlderFailure = null
        vm.loadMore()
        assertFalse(vm.state.value.olderFailed)
        assertEquals(60, vm.state.value.messages.size)
    }

    @Test
    fun aBusyOlderLoadIsNotMarkedFailedAndTheNextLoadWorks() {
        // #2172 review: BUSY (a sync saving mail) says nothing, so it isn't marked failed but busy, which the next
        // read of the list clears; the load after works.
        val core = FakeMailbox(stored = 10, onServer = 100)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        core.loadOlderFailure = SyncErrorKind.BUSY
        vm.loadMore()
        assertFalse(vm.state.value.olderFailed)
        assertTrue(vm.state.value.olderBusy)
        assertFalse(vm.state.value.isLoadingOlder)
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(FOLDER)))
        assertFalse(vm.state.value.olderBusy)
        core.loadOlderFailure = null
        vm.loadMore()
        assertEquals(60, vm.state.value.messages.size)
    }

    @Test
    fun aBusyReadAfterOlderMailLoadsIsNotMarkedFailed() {
        // #2172 review: the page arrived but the read back was BUSY; it's marked busy, not failed, and the sync's
        // own change shows the page without fetching another.
        val core = FakeMailbox(stored = 10, onServer = 100)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        val gate = CompletableDeferred<Unit>()
        core.loadOlderGate = gate
        vm.loadMore()
        core.listFailure = SyncErrorKind.BUSY
        gate.complete(Unit)
        assertFalse(vm.state.value.olderFailed)
        assertTrue(vm.state.value.olderBusy)
        assertFalse(vm.state.value.isLoadingOlder)
        core.listFailure = null
        assertTrue(core.events.tryEmit(CoreEvent.MessagesChanged(FOLDER)))
        assertFalse(vm.state.value.olderBusy)
        assertEquals(60, vm.state.value.messages.size)
    }

    @Test
    fun aBusyLoadReadsAgainByItselfWhenNoChangeComes() {
        // #2172 review: another folder's sync held the database, so no change to this folder comes; the list reads
        // itself again after a second, which clears the mark, and the end asks again.
        val core = FakeMailbox(stored = 10, onServer = 100)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        val gate = CompletableDeferred<Unit>()
        core.loadOlderGate = gate
        vm.loadMore()
        core.listFailure = SyncErrorKind.BUSY
        gate.complete(Unit)
        assertTrue(vm.state.value.olderBusy)
        core.listFailure = null
        main.scheduler.advanceTimeBy(MessageListViewModel.BUSY_RETRY_MS[0] + 1)
        assertFalse(vm.state.value.olderBusy)
        assertFalse(vm.state.value.olderFailed)
        assertEquals(60, vm.state.value.messages.size)
    }

    @Test
    fun olderMailBusyWhileReadsWorkStopsAskingAfterAFewLoads() {
        // Self-review: loadOlder meets BUSY each time while reads work. Each read clears the mark and the list asks
        // again, but the waits keep growing and the fourth busy load counts as failed, not one fetch a second.
        val core = FakeMailbox(stored = 10, onServer = 100)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        core.loadOlderFailure = SyncErrorKind.BUSY
        for (wait in MessageListViewModel.BUSY_RETRY_MS) {
            vm.loadMore()
            assertTrue(vm.state.value.olderBusy)
            main.scheduler.advanceTimeBy(wait + 1)
            assertFalse(vm.state.value.olderBusy)
            assertFalse(vm.state.value.olderFailed)
        }
        vm.loadMore()
        main.scheduler.advanceTimeBy(1)
        assertFalse(vm.state.value.olderBusy)
        assertTrue(vm.state.value.olderFailed)
    }

    @Test
    fun aDatabaseBusyForLongCountsAsAFailedLoad() {
        // #2172 review: a few tries, then it's left as a failed load, which scrolling back to the end asks again.
        val core = FakeMailbox(stored = 10, onServer = 100)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        val gate = CompletableDeferred<Unit>()
        core.loadOlderGate = gate
        vm.loadMore()
        core.listFailure = SyncErrorKind.BUSY
        gate.complete(Unit)
        main.scheduler.advanceTimeBy(MessageListViewModel.BUSY_RETRY_MS.sum() - 1)
        assertTrue(vm.state.value.olderBusy)
        main.scheduler.advanceTimeBy(2)
        assertFalse(vm.state.value.olderBusy)
        assertTrue(vm.state.value.olderFailed)
        main.scheduler.advanceTimeBy(60_000)
        assertTrue(vm.state.value.olderFailed)
    }

    @Test
    fun aFailedReadAfterOlderMailLoadsCountsAsAFailedLoad() {
        // #2172 review: the page arrived but couldn't be read back; the list's end doesn't ask again by itself.
        val core = FakeMailbox(stored = 10, onServer = 100)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        val gate = CompletableDeferred<Unit>()
        core.loadOlderGate = gate
        vm.loadMore()
        core.listFailure = SyncErrorKind.STORAGE
        gate.complete(Unit)
        assertTrue(vm.state.value.olderFailed)
        assertFalse(vm.state.value.isLoadingOlder)
        assertEquals(10, vm.state.value.messages.size)
    }

    @Test
    fun stopsAskingOnceTheServerHasNoOlderMessages() {
        val core = FakeMailbox(stored = 10, onServer = 0)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        vm.loadMore()
        assertTrue(vm.state.value.endReached)
        vm.loadMore()
        assertEquals(1, core.loadOlderCalls)
    }

    @Test
    fun messagesChangedReloadsTheLoadedRange() {
        val core = FakeMailbox(stored = 120)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        vm.loadMore()
        assertEquals(100, vm.state.value.messages.size)

        core.messages = listOf(summary(500)) + core.messages.map { if (it.id == 119L) it.copy(isSeen = true) else it }
        core.events.tryEmit(CoreEvent.MessagesChanged(FOLDER))

        val messages = vm.state.value.messages
        assertEquals(100, messages.size) // the loaded range is kept, not reset to one page
        assertEquals(500L, messages.first().id)
        assertTrue(messages.first { it.id == 119L }.isSeen)
    }

    @Test
    fun anUndoneActionIsReportedOnce() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            core.events.tryEmit(CoreEvent.ActionFailed(1, ActionKind.MOVE, listOf(7L), SyncErrorKind.PROTOCOL))
            assertEquals(listOf(R.string.action_undone), vm.actionsUndone.first { it.isNotEmpty() })
            assertEquals(3, vm.state.value.messages.size)
        }

    @Test
    fun anUndoneNoticeWaitsUntilItsSnackbarWasShown() =
        runTest {
            // #680: the list left mid-snackbar (a message opened) and comes back: the notice is still there.
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            core.events.tryEmit(CoreEvent.ActionFailed(1, ActionKind.MOVE, listOf(7L), SyncErrorKind.PROTOCOL))
            assertEquals(listOf(R.string.action_undone), vm.actionsUndone.first { it.isNotEmpty() })
            assertEquals("not shown yet: still waiting", listOf(R.string.action_undone), vm.actionsUndone.value)
            vm.actionUndoneShown(R.string.action_undone)
            assertTrue(vm.actionsUndone.value.isEmpty())
        }

    @Test
    fun aFolderResetNoticeIsNotReplacedByALaterOneAndShowsOnce() =
        runTest {
            // #541: a reset drops several changes at once, and a refusal can follow before the snackbar shows.
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            val reset = CoreEvent.ActionFailed(1, ActionKind.MOVE, listOf(7L), SyncErrorKind.FOLDER_RESET)
            core.events.tryEmit(reset)
            core.events.tryEmit(reset.copy(messageIds = listOf(8L)))
            core.events.tryEmit(CoreEvent.ActionFailed(1, ActionKind.FLAG, listOf(9L), SyncErrorKind.PROTOCOL))
            val waiting = vm.actionsUndone.first { it.size == 2 }
            assertEquals(listOf(R.string.action_dropped_folder_reset, R.string.action_undone), waiting)
            // Shown: the same notice can come again later.
            vm.actionUndoneShown(R.string.action_dropped_folder_reset)
            vm.actionUndoneShown(R.string.action_undone)
            core.events.tryEmit(reset)
            assertEquals(listOf(R.string.action_dropped_folder_reset), vm.actionsUndone.first { it.isNotEmpty() })
        }

    @Test
    fun eachFolderResetReasonHasItsOwnNotice() {
        val failed = CoreEvent.ActionFailed(1, ActionKind.MOVE, listOf(7L), SyncErrorKind.PROTOCOL)
        val notice = { reason: SyncErrorKind -> undoneMessage(failed.copy(reason = reason)) }
        assertEquals(R.string.action_dropped_folder_reset, notice(SyncErrorKind.FOLDER_RESET))
        assertEquals(R.string.action_unfinished_folder_reset, notice(SyncErrorKind.FOLDER_RESET_UNFINISHED))
        assertEquals(R.string.action_undone, notice(SyncErrorKind.PROTOCOL))
        // #1447: the folder was deleted on the server.
        assertEquals(R.string.action_undone_folder_gone, notice(SyncErrorKind.NOT_FOUND))
        assertEquals(R.string.action_undone, notice(SyncErrorKind.NETWORK))
    }

    @Test
    fun eventsForOtherFoldersAreIgnored() {
        val core = FakeMailbox(stored = 3)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        core.messages = emptyList()
        core.events.tryEmit(CoreEvent.MessagesChanged(FOLDER + 1))
        core.events.tryEmit(CoreEvent.SyncError(1, SyncErrorKind.AUTH))
        assertEquals(3, vm.state.value.messages.size)
    }

    @Test
    fun readsALargeFolderInChunksTheCoreAccepts() {
        val core = FakeMailbox(stored = 5_000)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        repeat(30) { vm.loadMore() }
        assertEquals(31 * MessageListViewModel.PAGE_SIZE, vm.state.value.messages.size)
        assertEquals(
            (5_000L downTo 3_451L).toList(),
            vm.state.value.messages
                .map { it.id },
        )
    }

    @Test
    fun scrollingReadsOnlyTheNextPage() {
        val core = FakeMailbox(stored = 5_000)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        val before = core.rowsRead
        repeat(30) { vm.loadMore() }
        assertEquals(30 * MessageListViewModel.PAGE_SIZE, core.rowsRead - before)
    }

    @Test
    fun failedFirstReadShowsAnErrorState() {
        val core = FakeMailbox(stored = 3)
        core.listFailure = SyncErrorKind.STORAGE
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        assertEquals(SyncErrorKind.STORAGE, vm.state.value.loadError)
        assertFalse(vm.state.value.isLoading)

        core.listFailure = null
        vm.refresh()
        assertNull(vm.state.value.loadError)
        assertEquals(3, vm.state.value.messages.size)
    }

    @Test
    fun swipesRunThroughTheCoreAndArchiveOffersUndo() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            val unread = summary(1)
            vm.swipe(unread, SwipeAction.READ_UNREAD)
            vm.swipe(unread.copy(isSeen = true), SwipeAction.READ_UNREAD)
            vm.swipe(unread, SwipeAction.FLAG)
            vm.swipe(unread.copy(isFlagged = true), SwipeAction.FLAG)
            vm.swipe(unread, SwipeAction.NONE)
            vm.move(1, 9)
            assertEquals(
                listOf(
                    MessageAction.MarkRead to false,
                    MessageAction.MarkUnread to false,
                    MessageAction.Flag to false,
                    MessageAction.Unflag to false,
                    MessageAction.Move(9) to false,
                ),
                core.swiped,
            )
            vm.swipe(unread, SwipeAction.ARCHIVE)
            assertEquals(UndoOffer(1, SwipeAction.ARCHIVE, 0), vm.undoOffer.value)
            vm.swipe(unread, SwipeAction.DELETE)
            assertEquals(UndoOffer(1, SwipeAction.DELETE, 0), vm.undoOffer.value)
            assertEquals(listOf(MessageAction.Archive to true, MessageAction.Delete to true), core.swiped.takeLast(2))
        }

    @Test
    fun aNewerUndoOfferReplacesTheOlderAndKeepsItsOwnWindow() =
        runTest {
            // #656: two swipes 1 s apart. A queue showed the second offer only once the first had gone,
            // from 5 s to 10 s after its action, past the core's hold for it.
            val core = FakeMailbox(stored = 2)
            val clock = TestUndoClock()
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, clock)
            vm.swipe(summary(1), SwipeAction.DELETE)
            val first = vm.undoOffer.value
            assertEquals(UndoOffer(1, SwipeAction.DELETE, 0), first)
            assertEquals("a single swipe gets the full window", UNDO_WINDOW_MS, vm.undoTimeLeft(checkNotNull(first)))
            clock.now = 1_000
            vm.swipe(summary(2), SwipeAction.DELETE)
            val second = vm.undoOffer.value
            assertEquals("only the newest is on offer", UndoOffer(2, SwipeAction.DELETE, 1_000), second)
            assertEquals(UNDO_WINDOW_MS, vm.undoTimeLeft(checkNotNull(second)))
            // The replaced offer's screen finishing doesn't take the newer one away.
            vm.undoOfferDone(first)
            assertEquals(second, vm.undoOffer.value)
            clock.now = 1_000 + UNDO_WINDOW_MS - 1
            assertEquals(1L, vm.undoTimeLeft(second))
            clock.now = 1_000 + UNDO_WINDOW_MS
            assertEquals("never shown past its own window", 0L, vm.undoTimeLeft(second))
            vm.undoOfferDone(second)
            assertNull(vm.undoOffer.value)
        }

    @Test
    fun aBulkOfferReplacesASwipeOfferToo() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val clock = TestUndoClock()
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, clock)
            vm.swipe(summary(1), SwipeAction.ARCHIVE)
            clock.now = 500
            vm.toggleMessage(3)
            vm.toggleMessage(2)
            vm.bulk(BulkAction.ARCHIVE)
            val offer = vm.bulkOffer()
            assertEquals(BulkUndoKind.ARCHIVED, offer.kind)
            assertEquals(500L, offer.offeredAt)
        }

    @Test
    fun theListCatchesUpWhenItIsShownAgain() =
        runTest {
            // #745: a conversation replaced the list and archived one of its messages; the list missed the
            // change. Back on screen, it re-reads its conversations.
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            // The first showing is init's own read: no second read for it (#785 review).
            vm.onShown()
            core.threads = listOf(thread(4, count = 3u))
            vm.onShown()
            assertEquals(listOf(3u), threadCounts(vm))
            core.threads = listOf(thread(4, count = 2u))
            vm.onShown()
            assertEquals("the count after the archive", listOf(2u), threadCounts(vm))
        }

    @Test
    fun aListTakesOnlyItsOwnAccountsHandOffAndOnlyFreshNotices() =
        runTest {
            // #839: an Undo handed for account 2 isn't taken by account 1's list; All inboxes takes any.
            val clock = TestUndoClock(10_000)
            val handOff = UndoHandOff()
            val vm = MessageListViewModel(FakeMailbox(stored = 1), FakeAppSettings(), FOLDER, clock, handOff)
            assertTrue(vm.takesFor(accountId = 1, listAccount = 1))
            assertFalse(vm.takesFor(accountId = 2, listAccount = 1))
            val all =
                MessageListViewModel(FakeMailbox(stored = 1), FakeAppSettings(), UNIFIED_FOLDER_ID, clock, handOff)
            assertTrue(all.takesFor(accountId = 2, listAccount = 1))
            // A refusal notice is shown only within the Undo window.
            handOff.notice(1, 1, at = 10_000 - UNDO_WINDOW_MS + 1)
            assertTrue(vm.takeNotice(checkNotNull(handOff.notice.value)))
            handOff.notice(1, 1, at = 10_000 - UNDO_WINDOW_MS)
            assertFalse(vm.takeNotice(checkNotNull(handOff.notice.value)))
            // #1369: taken once only, so it never shows on two screens.
            handOff.notice(1, 1, at = 10_000)
            val notice = checkNotNull(handOff.notice.value)
            assertTrue(vm.takeNotice(notice))
            assertFalse(all.takeNotice(notice))
        }

    @Test
    fun aTooLateNoticeIsHeldUntilAScreenHasShownIt() =
        runTest {
            // #1149: with no screen to take it (one torn down by a rotation), the notice waits for the next one.
            val core = FakeMailbox(stored = 3).apply { undoResult = false }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.undo(1)
            assertEquals(
                listOf(app.mailcrane.R.string.swipe_undo_too_late),
                vm.notices.items.value
                    .map { it.value },
            )
            assertEquals(app.mailcrane.R.string.swipe_undo_too_late, vm.notices.first())
            assertTrue(
                "shown once, then gone",
                vm.notices.items.value
                    .isEmpty(),
            )
        }

    @Test
    fun undoTooLateAndRefusedSwipesAreExplained() =
        runTest {
            val core = FakeMailbox(stored = 3).apply { undoResult = false }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.undo(1)
            assertEquals(app.mailcrane.R.string.swipe_undo_too_late, vm.notices.first())
            core.actionFailure = ActionFailure.NoArchiveFolder()
            vm.swipe(summary(1), SwipeAction.ARCHIVE)
            assertEquals(app.mailcrane.R.string.action_no_archive_folder, vm.notices.first())
        }

    @Test
    fun swipeSettingsReachTheList() {
        val settings = FakeAppSettings()
        val vm = MessageListViewModel(FakeMailbox(stored = 1), settings, FOLDER, TestUndoClock())
        assertEquals(SwipeAction.READ_UNREAD to SwipeAction.ARCHIVE, vm.swipes.value)
        kotlinx.coroutines.runBlocking { settings.setSwipeLeft(SwipeAction.DELETE) }
        assertEquals(SwipeAction.READ_UNREAD to SwipeAction.DELETE, vm.swipes.value)
    }

    private fun thread(
        id: Long,
        count: UInt,
    ) = ThreadSummary(id, "Subject $id", listOf("Ana", "Bob"), count, 1u, id, false, false, id * 10)

    /**
     * #1198: a reload shows the messages and the conversations together. It used to show the messages first,
     * so a conversation of one whose message had gone showed as a conversation row until its conversation went
     * too; a swiped row came back for a split second.
     */
    @Test
    fun aConversationOfOneNeverShowsWithoutItsMessage() =
        runTest {
            val core =
                FakeMailbox(stored = 3).apply {
                    threads = (3L downTo 1L).map { oneMessageThread(it) }
                }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.onShown()
            val shown = mutableListOf<MessageListState>()
            core.onListThreads = { shown += vm.state.value }
            // Message 2 is archived: the core drops it and its conversation.
            core.messages = core.messages.filter { it.id != 2L }
            core.threads = core.threads.filter { it.threadId != 2L }
            vm.onShown()
            assertTrue("the conversations were read", shown.isNotEmpty())
            for (state in shown + vm.state.value) {
                val ids = state.messages.mapTo(HashSet()) { it.id }
                val alone = state.threads.filter { it.messageCount == 1u && it.newestMessageId !in ids }
                assertTrue("a conversation of one without its message: $alone", alone.isEmpty())
            }
            assertEquals(
                listOf(3L, 1L),
                vm.state.value.threads
                    .map { it.threadId },
            )
        }

    /**
     * #1198 self-review: when the conversations can't be read, a reload that dropped a message drops its
     * conversation of one too, rather than showing it as a conversation row of a message that's gone.
     */
    @Test
    fun whenConversationsCantBeReadAConversationOfOneWhoseMessageWentGoesToo() =
        runTest {
            val core = FakeMailbox(stored = 3).apply { threads = (3L downTo 1L).map { oneMessageThread(it) } }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.onShown()
            core.messages = core.messages.filter { it.id != 2L }
            core.onListThreads = { throw SyncFailure.Failed(SyncErrorKind.BUSY) }
            vm.onShown()
            assertEquals(
                listOf(3L, 1L),
                vm.state.value.threads
                    .map { it.threadId },
            )
        }

    /**
     * #1772 review: when conversations can't be read, a conversation of one whose message was never loaded (older
     * than the loaded messages) stays; only one whose message left the list goes.
     */
    @Test
    fun whenConversationsCantBeReadOnesBeyondTheLoadedMessagesStay() =
        runTest {
            val core =
                FakeMailbox(stored = 3).apply {
                    threads = (3L downTo 1L).map { oneMessageThread(it) } + oneMessageThread(99)
                }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.onShown()
            core.messages = core.messages.filter { it.id != 2L }
            core.onListThreads = { throw SyncFailure.Failed(SyncErrorKind.BUSY) }
            vm.onShown()
            assertEquals(
                listOf(3L, 1L, 99L),
                vm.state.value.threads
                    .map { it.threadId },
            )
        }

    /**
     * #1772 self-review: a scroll that grows the window while a reload reads the conversations doesn't make
     * the reload's full window look short, so the messages new mail pushed out keep their conversations.
     */
    @Test
    fun whenConversationsCantBeReadAScrollMeanwhileKeepsThePushedOutConversations() =
        runTest {
            val full = MessageListViewModel.PAGE_SIZE.toLong()
            val core =
                FakeMailbox(stored = full.toInt() + 10).apply {
                    threads = (full + 10 downTo 1L).map { oneMessageThread(it) }
                }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.onShown()
            // Three new messages push 11 to 13 out of the window; the reload waits in its conversation read.
            core.messages = (full + 13 downTo full + 11).map { summary(it) } + core.messages
            val gate = CompletableDeferred<Unit>()
            core.threadGate = gate
            core.threadFailure = SyncErrorKind.BUSY
            vm.onShown()
            // The user reaches the end meanwhile: the window grows, and the scroll waits for the reload.
            vm.loadMore()
            gate.complete(Unit)
            val ids =
                vm.state.value.threads
                    .map { it.threadId }
            assertTrue("11 to 13 kept: $ids", ids.containsAll(listOf(11L, 12L, 13L)))
        }

    /**
     * #1772 self-review: when conversations can't be read, the bottom message of a folder that doesn't fill the
     * window wasn't pushed out by anything; archived, its conversation of one goes too.
     */
    @Test
    fun whenConversationsCantBeReadTheBottomMessageOfAShortFolderGoes() =
        runTest {
            val core = FakeMailbox(stored = 3).apply { threads = (3L downTo 1L).map { oneMessageThread(it) } }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.onShown()
            core.messages = core.messages.filter { it.id != 1L }
            core.onListThreads = { throw SyncFailure.Failed(SyncErrorKind.BUSY) }
            vm.onShown()
            assertEquals(
                listOf(3L, 2L),
                vm.state.value.threads
                    .map { it.threadId },
            )
        }

    /**
     * #1772 review: when conversations can't be read, new mail that pushes the oldest loaded messages out of the
     * window doesn't drop their conversations of one: those messages are still in the folder.
     */
    @Test
    fun whenConversationsCantBeReadNewMailKeepsTheOldestConversations() =
        runTest {
            val full = MessageListViewModel.PAGE_SIZE.toLong()
            val core =
                FakeMailbox(stored = full.toInt()).apply {
                    threads =
                        (full downTo 1L).map { oneMessageThread(it) }
                }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.onShown()
            // Three new messages: the window holds the newest, so messages 1 to 3 are no longer loaded.
            core.messages = (full + 3 downTo full + 1).map { summary(it) } + core.messages
            core.onListThreads = { throw SyncFailure.Failed(SyncErrorKind.BUSY) }
            vm.onShown()
            assertFalse(
                "messages 1 to 3 are out of the window",
                vm.state.value.messages
                    .any { it.id <= 3L },
            )
            assertEquals(
                (full downTo 1L).toList(),
                vm.state.value.threads
                    .map { it.threadId },
            )
        }

    /**
     * #1198 self-review: conversations read for the grouping setting, which finish after a reload, don't put
     * back a conversation that reload dropped.
     */
    @Test
    fun conversationsReadBeforeAReloadDontPutBackWhatItDropped() =
        runTest {
            val core = FakeMailbox(stored = 3).apply { threads = (3L downTo 1L).map { oneMessageThread(it) } }
            val settings = FakeAppSettings()
            val vm = MessageListViewModel(core, settings, FOLDER, TestUndoClock())
            vm.onShown()
            settings.setGroupByConversation(false)
            val gate = CompletableDeferred<Unit>()
            core.threadGate = gate
            // Grouping back on: its conversation read waits, holding all three conversations.
            settings.setGroupByConversation(true)
            // Message 2 is archived meanwhile, and the list reloads.
            core.messages = core.messages.filter { it.id != 2L }
            core.threads = core.threads.filter { it.threadId != 2L }
            vm.onShown()
            gate.complete(Unit)
            assertEquals(
                listOf(3L, 1L),
                vm.state.value.threads
                    .map { it.threadId },
            )
        }

    /** A conversation of message [id] alone, as the core lists it. */
    private fun oneMessageThread(id: Long) =
        ThreadSummary(id, "Message $id", listOf("Ana"), 1u, 1u, id, false, false, id)

    /** #2134: a grouped folder of more than 500 conversations scrolls to its oldest one. */
    @Test
    fun aGroupedFolderScrollsPast500Conversations() =
        runTest {
            val n = 1_200
            val core = FakeMailbox(stored = n).apply { threads = (n.toLong() downTo 1L).map { oneMessageThread(it) } }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            repeat(n / MessageListViewModel.PAGE_SIZE + 1) { vm.loadMore() }
            assertTrue(vm.state.value.endReached)
            assertEquals(
                (n.toLong() downTo 1L).toList(),
                vm.state.value.threads
                    .map { it.threadId },
            )
            assertTrue("every read within the core's cap: ${core.threadLimits}", core.threadLimits.all { it <= 500 })
        }

    /** #2134: the rows at the chunk edges (250, 500) show once each, in order, with no gap. */
    @Test
    fun conversationsAtTheChunkEdgesShowOnceInOrder() =
        runTest {
            for (n in listOf(500, 501, 750, 1_000)) {
                val core =
                    FakeMailbox(stored = n).apply { threads = (n.toLong() downTo 1L).map { oneMessageThread(it) } }
                val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
                repeat(n / MessageListViewModel.PAGE_SIZE + 1) { vm.loadMore() }
                assertEquals(
                    "$n conversations",
                    (n.toLong() downTo 1L).toList(),
                    vm.state.value.threads
                        .map { it.threadId },
                )
            }
        }

    /** #2134: far fewer conversations than messages: a short chunk ends the read. */
    @Test
    fun aShortConversationChunkEndsTheRead() =
        runTest {
            val core = FakeMailbox(stored = 600).apply { threads = (100L downTo 1L).map { thread(it, 6u) } }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            repeat(600 / MessageListViewModel.PAGE_SIZE) { vm.loadMore() }
            core.threadLimits.clear()
            vm.refresh()
            assertEquals("one read, stopped by its short chunk", 1, core.threadLimits.size)
            assertEquals(100, vm.state.value.threads.size)
        }

    /** #2134: new mail between two chunks repeats a conversation; it shows once. */
    @Test
    fun aConversationRepeatedBetweenChunksShowsOnce() =
        runTest {
            val n = 600
            val core = FakeMailbox(stored = n).apply { threads = (n.toLong() downTo 1L).map { oneMessageThread(it) } }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            repeat(n / MessageListViewModel.PAGE_SIZE) { vm.loadMore() }
            // A new conversation arrives once the first chunk is read: the second starts one row early.
            var reads = 0
            core.onListThreads = {
                if (++reads == 2) core.threads = listOf(oneMessageThread(n + 1L)) + core.threads
            }
            vm.refresh()
            val ids =
                vm.state.value.threads
                    .map { it.threadId }
            assertEquals("no duplicate: $ids", ids.distinct(), ids)
            assertTrue((1L..n.toLong()).all { it in ids })
        }

    /** #2134: a failure on the second chunk keeps the conversations shown and posts the error. */
    @Test
    fun aFailedSecondChunkKeepsTheConversationsShown() =
        runTest {
            val n = 600
            val core = FakeMailbox(stored = n).apply { threads = (n.toLong() downTo 1L).map { oneMessageThread(it) } }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            repeat(n / MessageListViewModel.PAGE_SIZE) { vm.loadMore() }
            val shown = vm.state.value.threads
            assertEquals(n, shown.size)
            var reads = 0
            core.onListThreads = { if (++reads == 2) throw SyncFailure.Failed(SyncErrorKind.STORAGE) }
            vm.refresh()
            assertEquals(shown, vm.state.value.threads)
            assertEquals(SyncErrorKind.STORAGE, vm.errors.first())
        }

    @Test
    fun conversationsFollowTheSetting() =
        runTest {
            val core = FakeMailbox(stored = 3).apply { threads = listOf(thread(2, 2u), thread(1, 1u)) }
            val settings = FakeAppSettings()
            val vm = MessageListViewModel(core, settings, FOLDER, TestUndoClock())
            assertTrue(vm.state.value.grouped)
            assertEquals(
                listOf(2L, 1L),
                vm.state.value.threads
                    .map { it.threadId },
            )
            settings.setGroupByConversation(false)
            assertFalse(vm.state.value.grouped)
            assertTrue(
                vm.state.value.threads
                    .isEmpty(),
            )
            assertEquals(3, vm.state.value.messages.size)
        }

    @Test
    fun theUnifiedInboxListsEveryAccountAndSyncsThemAll() =
        runTest {
            val core =
                FakeMailbox(stored = 0).apply {
                    unified =
                        listOf(
                            summary(9).copy(accountId = 1, accountColor = 1u),
                            summary(8).copy(accountId = 2, accountColor = 2u),
                        )
                    threads = listOf(thread(1, 2u))
                }
            val vm = MessageListViewModel(core, FakeAppSettings(), UNIFIED_FOLDER_ID, TestUndoClock())
            assertEquals(
                listOf(9L, 8L),
                vm.state.value.messages
                    .map { it.id },
            )
            assertTrue(
                "no conversations in the unified inbox",
                vm.state.value.threads
                    .isEmpty(),
            )
            vm.refresh()
            assertEquals("once on opening, once on refresh", 2, core.unifiedSyncs)
            assertEquals(0, core.syncCalls)
        }

    @Test
    fun oneAccountFailingInTheUnifiedInboxIsReportedForThatAccount() =
        runTest {
            // #770: one account's sign-in expired and another's network failed while a third synced. Each is
            // reported naming its account (a sign-in first, so the accounts are read again); no list error.
            val core =
                FakeMailbox(stored = 0).apply {
                    unifiedReport =
                        UnifiedSyncReport(
                            listOf(
                                AccountSyncFailure(2, "b.user@example.com", SyncErrorKind.NETWORK),
                                AccountSyncFailure(1, "a.user@example.com", SyncErrorKind.SIGN_IN_AGAIN),
                                AccountSyncFailure(3, "c.user@example.com", SyncErrorKind.BUSY),
                            ),
                        )
                }
            val vm = MessageListViewModel(core, FakeAppSettings(), UNIFIED_FOLDER_ID, TestUndoClock())
            val reported =
                vm.accountFailures
                    .taken()
                    .take(2)
                    .toList()
            assertEquals(
                listOf(
                    AccountSyncFailure(1, "a.user@example.com", SyncErrorKind.SIGN_IN_AGAIN),
                    AccountSyncFailure(2, "b.user@example.com", SyncErrorKind.NETWORK),
                ),
                reported,
            )
            assertFalse(vm.state.value.isRefreshing)
        }

    // Multi-select (M4-14).

    private fun folder(
        id: Long,
        role: FolderRole? = null,
    ) = FolderSummary(id = id, displayName = "F$id", role = role, depth = 0u, unreadCount = 0u)

    @Test
    fun longPressStartsSelectionTapsToggleAndClearEndsIt() {
        val vm = MessageListViewModel(FakeMailbox(stored = 5), FakeAppSettings(), FOLDER, TestUndoClock())
        assertFalse(vm.state.value.selecting)
        vm.toggleMessage(5)
        vm.toggleMessage(4)
        assertTrue(vm.state.value.selecting)
        assertEquals(2, vm.state.value.selectedCount)
        vm.toggleMessage(5)
        assertEquals(setOf(4L), vm.state.value.selectedMessages)
        vm.clearSelection()
        assertFalse(vm.state.value.selecting)
    }

    @Test
    fun aBulkActionIsOneCoreCallForEverySelectedRowAndEndsSelection() {
        val core = FakeMailbox(stored = 5)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        vm.toggleMessage(5)
        vm.toggleMessage(3)
        vm.toggleThread(42)
        vm.bulk(BulkAction.READ)
        assertEquals(1, core.bulkCalls.size)
        val (selection, action, undoable) = core.bulkCalls.single()
        assertEquals(setOf(5L, 3L), selection.messageIds.toSet())
        assertEquals(listOf(42L), selection.threadIds)
        assertEquals(FOLDER, selection.folderId)
        assertEquals(MessageAction.MarkRead, action)
        assertFalse("read needs no undo", undoable)
        assertFalse(vm.state.value.selecting)
    }

    @Test
    fun readAndFlagTurnIntoUnreadAndUnflagWhenEverySelectedRowIs() {
        val core = FakeMailbox(stored = 3)
        core.messages = core.messages.map { it.copy(isSeen = true, isFlagged = it.id != 1L) }
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        vm.toggleMessage(3)
        vm.toggleMessage(2)
        assertTrue(vm.state.value.allSelectedRead)
        assertTrue(vm.state.value.allSelectedFlagged)
        vm.toggleMessage(1)
        assertFalse(vm.state.value.allSelectedFlagged)
    }

    @Test
    fun archiveOffersUndoForEveryMessageAndUndoTakesThemBack() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.toggleMessage(3)
            vm.toggleMessage(2)
            vm.bulk(BulkAction.ARCHIVE)
            assertEquals(MessageAction.Archive, core.bulkCalls.single().second)
            assertTrue("waits for a possible undo", core.bulkCalls.single().third)
            val offer = vm.bulkOffer()
            assertEquals(BulkUndoKind.ARCHIVED, offer.kind)
            assertEquals(setOf(3L, 2L), offer.messageIds.toSet())
            core.undoBulkResult = BulkUndo(2u, 0u)
            vm.undoBulk(offer.messageIds)
            assertEquals(listOf(offer.messageIds), core.undoBulkCalls)
        }

    /** #1135: asked twice for one offer (the tap's click, then the snackbar's coroutine), Undo runs once. */
    @Test
    fun aSwipesUndoAskedTwiceRunsOnceAndIsNoLongerOffered() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.swipe(summary(2), SwipeAction.ARCHIVE)
            val offer = vm.undoOffer.value!!
            vm.undoOnce(offer)
            vm.undoOnce(offer)
            assertEquals(listOf(2L), core.undoAsked)
            assertNull("not offered again after a rotation", vm.undoOffer.value)
        }

    @Test
    fun aBulkUndoAskedTwiceRunsOnce() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.toggleMessage(3)
            vm.toggleMessage(2)
            vm.bulk(BulkAction.ARCHIVE)
            val offer = vm.bulkOffer()
            core.undoBulkResult = BulkUndo(2u, 0u)
            vm.undoOnce(offer)
            vm.undoOnce(offer)
            assertEquals(listOf(offer.messageIds), core.undoBulkCalls)
            assertNull(vm.undoOffer.value)
        }

    @Test
    fun undoThatCameTooLateForSomeSaysSo() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            core.undoBulkResult = BulkUndo(1u, 1u)
            vm.undoBulk(listOf(3, 2))
            assertEquals(R.string.bulk_undo_partly_late, vm.notices.first())
            core.undoBulkResult = BulkUndo(0u, 2u)
            vm.undoBulk(listOf(3, 2))
            assertEquals(R.string.swipe_undo_too_late, vm.notices.first())
        }

    @Test
    fun deleteThatDeletedForGoodSaysSo() =
        runTest {
            val core = FakeMailbox(stored = 3).apply { deletedForGood = true }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.toggleMessage(3)
            vm.bulk(BulkAction.DELETE)
            assertEquals(1, vm.deletedForGood.first())
            assertNull("not an Undo offer", vm.undoOffer.value)
        }

    @Test
    fun aDeleteForGoodNeverReplacesALiveUndo() =
        runTest {
            // #679 review: swipe-delete A, then a permanent bulk delete; A's Undo stays.
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.swipe(summary(1), SwipeAction.DELETE)
            val live = vm.undoOffer.value
            core.deletedForGood = true
            vm.toggleMessage(3)
            vm.bulk(BulkAction.DELETE)
            assertEquals(1, vm.deletedForGood.first())
            assertEquals(live, vm.undoOffer.value)
        }

    @Test
    fun anOfferIsStampedBeforeTheCoreCallWhereTheHoldStarts() =
        runTest {
            // #679 review: the core's hold starts inside the call; a slow call mustn't start the Undo window
            // later than the hold.
            val core = FakeMailbox(stored = 3)
            val clock = TestUndoClock(1_000)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, clock)
            core.during = { clock.now += 2_000 }
            vm.swipe(summary(1), SwipeAction.DELETE)
            assertEquals(1_000L, vm.undoOffer.value?.offeredAt)
            vm.toggleMessage(3)
            vm.bulk(BulkAction.ARCHIVE)
            assertEquals(3_000L, vm.bulkOffer().offeredAt)
            assertEquals(UNDO_WINDOW_MS - 2_000, vm.undoTimeLeft(vm.bulkOffer()))
        }

    @Test
    fun dragToSelectExtendsShrinksAndDeselects() {
        val core = FakeMailbox(stored = 6)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        val rows = rowTargets(vm.state.value).map { (it as RowTarget.Message).id }
        // Long-press row 2, drag to row 5: rows 2 to 5 are selected.
        vm.startDragSelect(RowTarget.Message(rows[1]))
        vm.dragSelectTo(RowTarget.Message(rows[4]))
        assertEquals(rows.subList(1, 5).toSet(), vm.state.value.selectedMessages)
        // Back to row 3: rows 2 and 3.
        vm.dragSelectTo(RowTarget.Message(rows[2]))
        assertEquals(setOf(rows[1], rows[2]), vm.state.value.selectedMessages)
        vm.endDragSelect()
        // A drag that starts on a selected row deselects the rows it passes.
        vm.startDragSelect(RowTarget.Message(rows[2]))
        vm.dragSelectTo(RowTarget.Message(rows[0]))
        assertEquals(emptySet<Long>(), vm.state.value.selectedMessages)
        vm.endDragSelect()
        // Moving without a drag under way changes nothing.
        vm.dragSelectTo(RowTarget.Message(rows[5]))
        assertEquals(emptySet<Long>(), vm.state.value.selectedMessages)
    }

    /** #554 review: a sync during a drag doesn't bring back a row it removed, and removing the anchor ends the drag. */
    @Test
    fun aSyncDuringADragKeepsRemovedRowsOut() {
        val core = FakeMailbox(stored = 6)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        val rows = rowTargets(vm.state.value).map { (it as RowTarget.Message).id }
        vm.startDragSelect(RowTarget.Message(rows[1]))
        vm.dragSelectTo(RowTarget.Message(rows[3]))
        // A sync removes row 3 (index 2) while the finger is still down.
        core.messages = core.messages.filter { it.id != rows[2] }
        core.events.tryEmit(CoreEvent.MessagesChanged(FOLDER))
        vm.dragSelectTo(RowTarget.Message(rows[4]))
        assertEquals(setOf(rows[1], rows[3], rows[4]), vm.state.value.selectedMessages)
        // Now the anchor itself goes: the drag ends, and the selection stays as it is.
        core.messages = core.messages.filter { it.id != rows[1] }
        core.events.tryEmit(CoreEvent.MessagesChanged(FOLDER))
        val before = vm.state.value.selectedMessages
        vm.dragSelectTo(RowTarget.Message(rows[5]))
        assertEquals(before, vm.state.value.selectedMessages)
        assertEquals(false, rows[1] in vm.state.value.selectedMessages)
    }

    /** #1340: Select all selects every loaded message row, and a sync that removes one still prunes it. */
    @Test
    fun selectAllSelectsEveryLoadedRow() {
        val core = FakeMailbox(stored = 30)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        vm.toggleMessage(5)
        assertFalse(vm.state.value.allRowsSelected)
        vm.selectAll()
        assertEquals((1L..30L).toSet(), vm.state.value.selectedMessages)
        assertEquals(30, vm.state.value.selectedCount)
        assertTrue(vm.state.value.allRowsSelected)
        // A sync removes message 7: the selection loses it, as it always did.
        core.messages = core.messages.filter { it.id != 7L }
        core.events.tryEmit(CoreEvent.MessagesChanged(FOLDER))
        assertEquals(29, vm.state.value.selectedCount)
        assertFalse(7L in vm.state.value.selectedMessages)
        assertTrue(vm.state.value.allRowsSelected)
    }

    /**
     * #1340: grouped, Select all selects each row as the list shows it: a conversation row, a one-message conversation
     * as its message, and a one-message conversation whose message isn't loaded as a conversation row.
     */
    @Test
    fun selectAllSelectsConversationsWhenGrouped() {
        val core =
            FakeMailbox(stored = 3).apply {
                threads =
                    listOf(thread(2, 2u), thread(1, 1u).copy(newestMessageId = 1), thread(9, 1u))
            }
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        assertTrue(vm.state.value.grouped)
        vm.toggleThread(2)
        vm.selectAll()
        assertEquals(setOf(2L, 9L), vm.state.value.selectedThreads)
        assertEquals(setOf(1L), vm.state.value.selectedMessages)
        assertEquals(3, vm.state.value.selectedCount)
        assertTrue(vm.state.value.allRowsSelected)
    }

    @Test
    fun selectToHereSelectsFromTheLastToggledRow() {
        val core = FakeMailbox(stored = 6)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        val rows = rowTargets(vm.state.value).map { (it as RowTarget.Message).id }
        vm.toggleMessage(rows[4])
        vm.selectTo(RowTarget.Message(rows[1]))
        assertEquals(rows.subList(1, 5).toSet(), vm.state.value.selectedMessages)
        vm.clearSelection()
        assertEquals(emptySet<Long>(), vm.state.value.selectedMessages)
    }

    @Test
    fun aBulkActionThatLeftWakingMessagesSaysSo() =
        runTest {
            val core = FakeMailbox(stored = 3).apply { skippedWaking = 1u }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.toggleMessage(2)
            vm.toggleMessage(3)
            vm.bulk(BulkAction.ARCHIVE)
            assertEquals(R.string.bulk_skipped_waking, vm.notices.first())
        }

    @Test
    fun aRefusedBulkActionSaysWhy() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            core.actionFailure = ActionFailure.NoArchiveFolder()
            vm.toggleMessage(3)
            vm.bulk(BulkAction.ARCHIVE)
            assertEquals(R.string.action_no_archive_folder, vm.notices.first())
            core.actionFailure = ActionFailure.MixedAccounts()
            vm.toggleMessage(3)
            vm.bulkMove(9)
            assertEquals(R.string.bulk_move_one_account, vm.notices.first())
        }

    @Test
    fun rowsThatLeaveTheListLeaveTheSelection() {
        val core = FakeMailbox(stored = 3)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        vm.toggleMessage(3)
        vm.toggleMessage(2)
        core.messages = core.messages.filter { it.id != 3L }
        core.events.tryEmit(CoreEvent.MessagesChanged(FOLDER))
        assertEquals(setOf(2L), vm.state.value.selectedMessages)
        core.messages = emptyList()
        core.events.tryEmit(CoreEvent.MessagesChanged(FOLDER))
        assertFalse("nothing left: selection ends", vm.state.value.selecting)
    }

    @Test
    fun moveInAFolderOffersTheOtherFolders() {
        val core = FakeMailbox(stored = 3)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        vm.toggleMessage(3)
        vm.startMove(listOf(folder(FOLDER, FolderRole.INBOX), folder(8)))
        assertEquals(listOf(8L), vm.moveTargets.value?.map { it.id })
        vm.bulkMove(8)
        assertNull(vm.moveTargets.value)
        assertEquals(MessageAction.Move(8), core.bulkCalls.single().second)
    }

    @Test
    fun moveInTheUnifiedInboxNeedsOneAccount() =
        runTest {
            val core =
                FakeMailbox(stored = 0).apply {
                    unified =
                        listOf(
                            summary(9).copy(accountId = 1, accountColor = 1u),
                            summary(8).copy(accountId = 2, accountColor = 2u),
                            summary(7).copy(accountId = 2, accountColor = 2u),
                        )
                    accountFolders = listOf(folder(20, FolderRole.INBOX), folder(21))
                }
            val vm = MessageListViewModel(core, FakeAppSettings(), UNIFIED_FOLDER_ID, TestUndoClock())
            vm.toggleMessage(9)
            vm.toggleMessage(8)
            vm.startMove(emptyList())
            assertEquals(R.string.bulk_move_one_account, vm.notices.first())
            assertNull(vm.moveTargets.value)
            vm.toggleMessage(9)
            vm.toggleMessage(7)
            vm.startMove(emptyList())
            assertEquals("that account's folders, not its inbox", listOf(21L), vm.moveTargets.value?.map { it.id })
        }

    @Test
    fun selectionSurvivesWhatARotationKeeps() {
        // Rotation keeps the view model; the selection lives there, not in the composable.
        val core = FakeMailbox(stored = 3)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        vm.toggleMessage(2)
        vm.refresh()
        assertEquals(setOf(2L), vm.state.value.selectedMessages)
    }

    @Test
    fun aDeleteThatWouldBePermanentAsksFirstAndOffersNoUndo() =
        runTest {
            val core = FakeMailbox(stored = 3).apply { forGood = 2 }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.toggleMessage(3)
            vm.toggleMessage(2)
            vm.bulk(BulkAction.DELETE)
            assertEquals("asks before anything is deleted", 2, vm.state.value.confirmDeleteForGood)
            assertTrue(core.bulkCalls.isEmpty())
            vm.cancelDeleteForGood()
            assertEquals(0, vm.state.value.confirmDeleteForGood)
            assertEquals("cancel keeps the selection", 2, vm.state.value.selectedCount)

            vm.bulk(BulkAction.DELETE)
            core.deletedForGood = true
            vm.confirmDeleteForGood()
            val (_, action, undoable) = core.bulkCalls.single()
            assertEquals(MessageAction.Delete, action)
            assertFalse("no undo window for a permanent delete", undoable)
            assertEquals(2, vm.deletedForGood.first())
            assertFalse(vm.state.value.selecting)
        }

    @Test
    fun aDeleteToTrashDoesNotAskAndOffersUndo() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.toggleMessage(3)
            vm.bulk(BulkAction.DELETE)
            assertEquals(0, vm.state.value.confirmDeleteForGood)
            assertTrue(core.bulkCalls.single().third)
            assertEquals(BulkUndoKind.DELETED, vm.bulkOffer().kind)
        }

    @Test
    fun clearingTheSelectionDropsThePermanentDeleteQuestion() {
        val core = FakeMailbox(stored = 3).apply { forGood = 1 }
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        vm.toggleMessage(3)
        vm.bulk(BulkAction.DELETE)
        assertEquals(1, vm.state.value.confirmDeleteForGood)
        vm.clearSelection()
        assertEquals(0, vm.state.value.confirmDeleteForGood)
    }

    /** #552: a conversation row of thread 4 (message 40), unread or flagged as asked. */
    private fun swipedThread(
        unread: UInt = 0u,
        flagged: Boolean = false,
    ) = ThreadSummary(
        threadId = 4,
        subject = "Subject 4",
        participants = listOf("Ana", "Bob"),
        messageCount = 3u,
        unreadCount = unread,
        lastDate = 4,
        hasAttachments = false,
        isFlagged = flagged,
        newestMessageId = 40,
    )

    @Test
    fun anArchiveSwipeOnAConversationArchivesItsMessagesWithUndo() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.swipeThread(swipedThread(), SwipeAction.ARCHIVE)
            val (selection, action, undoable) = core.bulkCalls.single()
            assertEquals(listOf(4L), selection.threadIds)
            assertEquals(FOLDER, selection.folderId)
            assertTrue(selection.messageIds.isEmpty())
            assertEquals(MessageAction.Archive, action)
            assertTrue("waits for a possible undo", undoable)
            val offer = vm.bulkOffer()
            assertEquals(BulkUndoKind.ARCHIVED, offer.kind)
            assertEquals(listOf(40L), offer.messageIds)
            assertFalse("a swipe doesn't start selection", vm.state.value.selecting)
        }

    @Test
    fun readAndFlagSwipesOnAConversationGoByTheRow() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.swipeThread(swipedThread(unread = 2u), SwipeAction.READ_UNREAD)
            vm.swipeThread(swipedThread(unread = 0u), SwipeAction.READ_UNREAD)
            vm.swipeThread(swipedThread(flagged = false), SwipeAction.FLAG)
            vm.swipeThread(swipedThread(flagged = true), SwipeAction.FLAG)
            assertEquals(
                listOf(MessageAction.MarkRead, MessageAction.MarkUnread, MessageAction.Flag, MessageAction.Unflag),
                core.bulkCalls.map { it.second },
            )
            assertTrue("no undo for read and flag", core.bulkCalls.none { it.third })
        }

    @Test
    fun aDeleteSwipeOnAConversationThatWouldBePermanentAsksFirst() =
        runTest {
            val core = FakeMailbox(stored = 3).apply { forGood = 3 }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.swipeThread(swipedThread(), SwipeAction.DELETE)
            assertEquals(3, vm.state.value.confirmDeleteForGood)
            assertTrue("nothing deleted before the answer", core.bulkCalls.isEmpty())
            vm.cancelDeleteForGood()
            assertTrue(core.bulkCalls.isEmpty())

            vm.swipeThread(swipedThread(), SwipeAction.DELETE)
            vm.confirmDeleteForGood()
            val (selection, action, undoable) = core.bulkCalls.single()
            assertEquals("deletes the swiped conversation", listOf(4L), selection.threadIds)
            assertEquals(MessageAction.Delete, action)
            assertFalse(undoable)
        }

    @Test
    fun aSecondDeleteSwipeWhileTheFirstIsCountedIsDroppedAndTheFirstRowStaysAway() =
        runTest {
            // #579: the second swipe used to pass the guard while the first was still being counted.
            val gate = CompletableDeferred<Unit>()
            val core =
                FakeMailbox(stored = 3).apply {
                    forGood = 3
                    countGate = gate
                }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.swipeThread(swipedThread(), SwipeAction.DELETE)
            assertEquals("the first row stays swiped away", 4L, vm.state.value.deleteForGoodThread)
            vm.swipeThread(swipedThread().copy(threadId = 5), SwipeAction.DELETE)
            gate.complete(Unit)
            assertEquals(3, vm.state.value.confirmDeleteForGood)
            assertEquals("still the first one's question", 4L, vm.state.value.deleteForGoodThread)
            vm.confirmDeleteForGood()
            val deleted = core.bulkCalls.single().first
            assertEquals("only the first is deleted", listOf(4L), deleted.threadIds)
            assertEquals(
                "deleted: the row stays away until the list drops it (#882 review)",
                4L,
                vm.state.value.deleteForGoodThread,
            )
            vm.cancelDeleteForGood()

            // Answered: the next swipe asks again.
            vm.swipeThread(swipedThread().copy(threadId = 5), SwipeAction.DELETE)
            assertEquals(5L, vm.state.value.deleteForGoodThread)
            vm.cancelDeleteForGood()
            assertNull("cancelled: the row comes back", vm.state.value.deleteForGoodThread)
        }

    @Test
    fun archivingConversationsAlreadyInArchiveSaysSo() =
        runTest {
            // #579: the core's AlreadyArchived is said, not a generic failure.
            val core = FakeMailbox(stored = 3).apply { actionFailure = ActionFailure.AlreadyArchived() }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.swipeThread(swipedThread(), SwipeAction.ARCHIVE)
            assertEquals(R.string.bulk_already_archived, vm.notices.first())
        }

    @Test
    fun aColourFlagOnTheSelectionIsOneBulkActionWithUndo() =
        runTest {
            // #262: ticked colours are those every selected row has; a pick sets it on all, with Undo.
            val core = FakeMailbox(stored = 3)
            core.messages =
                listOf(
                    summary(3).copy(colourFlags = listOf(ColourFlag.WORK, ColourFlag.TO_DO)),
                    summary(2).copy(colourFlags = listOf(ColourFlag.WORK)),
                    summary(1),
                )
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.toggleMessage(3)
            vm.toggleMessage(2)
            assertEquals(setOf(ColourFlag.WORK), vm.state.value.selectedColourFlags)
            vm.colourFlagSelection(ColourFlag.LATER, on = true)
            val (_, action, undoable) = core.bulkCalls.single()
            assertEquals(MessageAction.ColourFlag(ColourFlag.LATER, true), action)
            assertTrue(undoable)
            assertEquals(BulkUndoKind.COLOURED, vm.bulkOffer().kind)
            assertFalse("selecting ends", vm.state.value.selecting)
        }

    @Test
    fun theKeptOnThisPhoneNoticeIsMarkedShownOnlyOnceTheScreenShowedIt() =
        runTest {
            // #262: pending notices (from a background replay) are offered when a list opens; the account is
            // marked shown only when the screen says it showed the snackbar (#944 review).
            val core = FakeMailbox(stored = 1).apply { pendingNotices = listOf(7L) }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            assertTrue(vm.colourNotice.value)
            assertTrue("not before it is shown", core.noticesShown.isEmpty())
            val accounts = vm.colourNoticeAccounts()
            assertEquals(listOf(7L), accounts)
            vm.colourNoticeShown(accounts)
            assertFalse(vm.colourNotice.value)
            assertEquals(listOf(7L), core.noticesShown)
            // Another list showed it meanwhile: re-read before showing, nothing left, the flag goes down.
            core.pendingNotices = listOf(9L)
            core.events.emit(CoreEvent.ColourFlagsLocalOnly(9L))
            assertTrue(vm.colourNotice.value)
            core.pendingNotices = emptyList()
            assertTrue(vm.colourNoticeAccounts().isEmpty())
            assertFalse(vm.colourNotice.value)
            // A new one, as it happens.
            core.pendingNotices = listOf(8L)
            core.events.emit(CoreEvent.ColourFlagsLocalOnly(8L))
            assertTrue(vm.colourNotice.value)
        }

    @Test
    fun aSelectedConversationTicksTheColoursAllItsMessagesHave() =
        runTest {
            // #944 review: Work on every message is ticked (so a tap clears it); Later on only some isn't.
            val core = FakeMailbox(stored = 3)
            core.threads =
                listOf(
                    thread(4, count = 2u).copy(
                        colourFlags = listOf(ColourFlag.WORK, ColourFlag.LATER),
                        colourFlagsOnAll = listOf(ColourFlag.WORK),
                    ),
                )
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.toggleThread(4)
            assertEquals(setOf(ColourFlag.WORK), vm.state.value.selectedColourFlags)
        }

    @Test
    fun aDeleteSwipeOnAConversationToTrashOffersUndo() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.swipeThread(swipedThread(), SwipeAction.DELETE)
            assertEquals(0, vm.state.value.confirmDeleteForGood)
            assertEquals(MessageAction.Delete, core.bulkCalls.single().second)
            assertEquals(BulkUndoKind.DELETED, vm.bulkOffer().kind)
        }

    @Test
    fun aMoveSwipeOnAConversationMovesItsMessagesWithUndo() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.swipeThread(swipedThread(), SwipeAction.MOVE)
            assertTrue("the screen asks for the folder first", core.bulkCalls.isEmpty())
            vm.moveThread(4, 9)
            val (selection, action, _) = core.bulkCalls.single()
            assertEquals(listOf(4L), selection.threadIds)
            assertEquals(MessageAction.Move(9), action)
            assertEquals(BulkUndoKind.MOVED, vm.bulkOffer().kind)
        }

    /** #504: a swipe or bulk action on a message coming back from snooze says so, not a generic error. */
    @Test
    fun actionsOnAWakingMessageSayItIsComingBack() =
        runTest {
            val core = FakeMailbox(stored = 3).apply { actionFailure = ActionFailure.Waking() }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.swipe(core.messages.first(), SwipeAction.ARCHIVE)
            assertEquals(R.string.action_waking, vm.notices.first())
            vm.toggleMessage(3)
            vm.bulk(BulkAction.ARCHIVE)
            assertEquals(R.string.action_waking, vm.notices.first())
            vm.swipeThread(swipedThread(), SwipeAction.ARCHIVE)
            assertEquals(R.string.action_waking, vm.notices.first())
        }

    /** #560 review: a reload (new mail, a sync) doesn't close a swiped conversation's "Delete for good?". */
    @Test
    fun aSwipedConversationsDeleteQuestionOutlivesAReload() =
        runTest {
            val core = FakeMailbox(stored = 3).apply { forGood = 3 }
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
            vm.swipeThread(swipedThread(), SwipeAction.DELETE)
            assertEquals(3, vm.state.value.confirmDeleteForGood)
            core.events.tryEmit(CoreEvent.MessagesChanged(FOLDER))
            assertEquals("still asking after the reload", 3, vm.state.value.confirmDeleteForGood)
            // A second swiped delete while the first waits doesn't replace it.
            vm.swipeThread(swipedThread().copy(threadId = 6), SwipeAction.DELETE)
            vm.confirmDeleteForGood()
            val (selection, _, _) = core.bulkCalls.single()
            assertEquals(listOf(4L), selection.threadIds)
            assertEquals(0, vm.state.value.confirmDeleteForGood)
        }

    @Test
    fun noSwipeBeforeTheSwipeSettingsAreRead() {
        // #696: until DataStore's first value there are no swipes, never the defaults (READ_UNREAD, ARCHIVE): a swipe
        // left right after a cold start archived even with Mark read stored.
        val settings = GatedAppSettings()
        kotlinx.coroutines.runBlocking { settings.stored.setSwipeLeft(SwipeAction.READ_UNREAD) }
        val vm = MessageListViewModel(FakeMailbox(stored = 1), settings, FOLDER, TestUndoClock())
        assertNull(vm.swipes.value)
        settings.open()
        assertEquals(SwipeAction.READ_UNREAD to SwipeAction.READ_UNREAD, vm.swipes.value)
    }

    @Test
    fun aDeleteHandedFromAnOpenMessageIsTheListsUndo() =
        runTest {
            // #1008: Delete from an open message hands its Undo here; the list offers it, and Undo asks the core
            // to take back that message.
            val core = FakeMailbox(stored = 3)
            val handOff = UndoHandOff()
            val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock(), handOff)
            handOff.handToList(UndoOffer(2, SwipeAction.DELETE, 0), accountId = 1)
            val handed = vm.handedOffers.value ?: error("handed")
            vm.takeHanded(handed)
            assertEquals(UndoOffer(2, SwipeAction.DELETE, 0), vm.undoOffer.value)
            assertNull("taken", handOff.pending.value)
            vm.undo(2)
            assertEquals(listOf(2L), core.undoAsked)
        }

    // #3025: Block sender from the selection.

    private fun TestScope.blockingList(core: FakeMailbox): MessageListViewModel {
        core.candidates = listOf(ANN)
        val vm = MessageListViewModel(core, FakeAppSettings(), FOLDER, TestUndoClock())
        backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) { vm.followBlockCandidates() }
        vm.toggleMessage(3)
        vm.toggleMessage(2)
        return vm
    }

    @Test
    fun blockCandidatesFollowTheSelection() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = blockingList(core)
            assertEquals(listOf(ANN), vm.blockCandidates.value)
            assertEquals(
                setOf(3L, 2L),
                core.candidateReads
                    .last()
                    .messageIds
                    .toSet(),
            )
            val reads = core.candidateReads.size
            vm.clearSelection()
            assertTrue("nobody to block", vm.blockCandidates.value.isEmpty())
            assertEquals("nothing read without a selection", reads, core.candidateReads.size)
        }

    /** #3238 review: until the new selection is read, the old one's senders must be neither offered nor blocked. */
    @Test
    fun aDeselectedSenderIsNeitherOfferedNorBlockedWhileTheNewReadRuns() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = blockingList(core)
            core.candidates = listOf(ANN, BOB)
            vm.toggleMessage(1)
            assertEquals(listOf(ANN, BOB), vm.blockCandidates.value)
            val blockBob = BlockChoice(1, BlockedSenderKind.ADDRESS, "bob@example.com", listOf(1L))

            core.candidates = listOf(ANN)
            core.candidateGate = CompletableDeferred()
            vm.toggleMessage(1)
            assertTrue("not offered", vm.blockCandidates.value.isEmpty())
            vm.block(listOf(BLOCK_ANN, blockBob))
            assertEquals(R.string.block_sender_messages_gone, vm.notices.first())

            core.candidateGate?.complete(Unit)
            assertEquals(listOf(ANN), vm.blockCandidates.value)
            // A sheet opened before still lists Bob.
            vm.block(listOf(BLOCK_ANN, blockBob))
            assertTrue("nobody blocked", core.blockCalls.isEmpty())
            assertTrue("still selected", vm.state.value.selecting)
            vm.block(listOf(BLOCK_ANN))
            assertEquals(listOf(listOf(BLOCK_ANN)), core.blockCalls)
        }

    /** A sync while the sheet is open must not swap the rows under a finger, or close it. */
    @Test
    fun theOpenBlockSheetKeepsItsSenders() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = blockingList(core)
            vm.openBlockSheet()
            for (later in listOf(listOf(ANN, BOB), emptyList())) {
                core.candidates = later
                core.events.tryEmit(CoreEvent.MessagesChanged(FOLDER))
                assertEquals(later, vm.blockCandidates.value)
                assertEquals(listOf(ANN), vm.blockSheet.value)
            }
            vm.closeBlockSheet()
            vm.openBlockSheet()
            assertTrue("nobody on offer, no sheet", vm.blockSheet.value.isEmpty())
        }

    /** A re-read of the same selection keeps its senders on offer meanwhile. */
    @Test
    fun aReReadOfTheSameSelectionKeepsTheOffer() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = blockingList(core)
            core.candidateGate = CompletableDeferred()
            core.events.tryEmit(CoreEvent.MessagesChanged(FOLDER))
            assertEquals(listOf(ANN), vm.blockCandidates.value)
        }

    /** A sync can add or remove messages of a selected conversation: "Try again" must not send the old ones. */
    @Test
    fun blockCandidatesAreReadAgainAfterAChangeAndARefusal() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = blockingList(core)
            val fewer = ANN.copy(messageIds = listOf(3L))
            core.candidates = listOf(fewer)
            core.events.tryEmit(CoreEvent.MessagesChanged(FOLDER))
            assertEquals("after a change", listOf(fewer), vm.blockCandidates.value)
            core.candidates = listOf(ANN)
            core.blockFailure = BlockFailure.Messages()
            vm.block(listOf(BLOCK_ANN.copy(messageIds = listOf(3L))))
            assertEquals("the core refused", 1, core.blockCalls.size)
            assertEquals("after a refusal", listOf(ANN), vm.blockCandidates.value)
        }

    @Test
    fun blockingASenderTrashesTheirMessagesAndOneUndoTakesBothBack() =
        runTest {
            val core = FakeMailbox(stored = 3)
            val vm = blockingList(core)
            vm.block(listOf(BLOCK_ANN))
            assertEquals(listOf(listOf(BLOCK_ANN)), core.blockCalls)
            assertFalse("selection ends", vm.state.value.selecting)
            val offer = vm.bulkOffer()
            assertEquals(listOf(3L, 2L), offer.messageIds)
            assertEquals(
                BlockedUndo(applied(listOf(BLOCK_ANN)), 1, BlockedSenderKind.ADDRESS, "ann@example.org"),
                offer.blocked,
            )
            vm.undoOnce(offer)
            vm.undoOnce(offer)
            assertEquals("once", listOf(applied(listOf(BLOCK_ANN))), core.undoBlockCalls)
            assertTrue("not the plain undo, which would leave them blocked", core.undoBulkCalls.isEmpty())
            assertNull(vm.undoOffer.value)
        }

    @Test
    fun aRefusedBlockSaysWhyAndChangesNothing() =
        runTest {
            val texts =
                mapOf(
                    BlockFailure.NoTrash() to R.string.block_sender_no_trash,
                    BlockFailure.OwnAddress() to R.string.block_sender_own_address,
                    BlockFailure.SharedDomain() to R.string.block_sender_shared_domain,
                    BlockFailure.TooMany() to R.string.block_sender_too_many,
                    BlockFailure.Invalid() to R.string.block_sender_invalid,
                    BlockFailure.Messages() to R.string.block_sender_messages_gone,
                    BlockFailure.Storage() to R.string.block_sender_failed,
                )
            for ((failure, text) in texts) {
                val core = FakeMailbox(stored = 3).apply { blockFailure = failure }
                val vm = blockingList(core)
                vm.block(listOf(BLOCK_ANN))
                assertEquals("$failure", text, vm.notices.first())
                assertNull("no Undo", vm.undoOffer.value)
                assertTrue("still selected", vm.state.value.selecting)
                // It can be tried again.
                vm.block(listOf(BLOCK_ANN))
                assertEquals(2, core.blockCalls.size)
            }
        }

    @Test
    fun aSecondBlockWhileTheFirstRunsIsIgnored() =
        runTest {
            val core = FakeMailbox(stored = 3).apply { blockGate = CompletableDeferred() }
            val vm = blockingList(core)
            vm.block(listOf(BLOCK_ANN))
            vm.block(listOf(BLOCK_ANN))
            core.blockGate?.complete(Unit)
            assertEquals(1, core.blockCalls.size)
        }

    @Test
    fun messagesThatAreWakingStayAndItSaysSo() =
        runTest {
            val core = FakeMailbox(stored = 3).apply { blockWaking = 1u }
            val vm = blockingList(core)
            vm.block(listOf(BLOCK_ANN))
            assertEquals(R.string.bulk_skipped_waking, vm.notices.first())
        }

    @Test
    fun anUndoOfABlockSaysWhatItCouldNotDo() =
        runTest {
            val cases =
                listOf(
                    BlockUndone(BulkUndo(0u, 2u)) to R.string.block_sender_undo_too_late,
                    BlockUndone(BulkUndo(1u, 1u)) to R.string.bulk_undo_partly_late,
                    BlockUndone(BulkUndo(2u, 0u), stillBlocked = true) to R.string.block_sender_undo_still_blocked,
                    BlockUndone(BulkUndo(0u, 2u), stillBlocked = true) to
                        R.string.block_sender_undo_still_blocked_too_late,
                    null to R.string.block_sender_undo_failed,
                )
            for ((result, text) in cases) {
                val core = FakeMailbox(stored = 3)
                if (result == null) core.undoBlockFailure = BlockFailure.Storage() else core.undoBlockResult = result
                val vm = blockingList(core)
                vm.block(listOf(BLOCK_ANN))
                vm.undoOnce(vm.bulkOffer())
                assertEquals("$result", text, vm.notices.first())
            }
        }

    @Test
    fun theSnackbarNamesOneSenderOrDomainAndCountsSeveral() {
        val idn = BlockCandidate(1, "a@xn--bcher-kva.example", "a@bücher.example", null, null, listOf(1L))
        val blockIdn = BlockChoice(1, BlockedSenderKind.ADDRESS, idn.address, idn.messageIds)
        assertEquals("a@bücher.example", blockedUndo(applied(listOf(blockIdn)), listOf(blockIdn), listOf(idn)).display)
        val domain = blockedUndo(applied(listOf(BLOCK_BOBS)), listOf(BLOCK_BOBS), listOf(ANN, BOB))
        assertEquals("example.com", domain.display)
        assertEquals(BlockedSenderKind.DOMAIN, domain.kind)
        assertEquals(2, blockedUndo(applied(emptyList()), listOf(BLOCK_ANN, BLOCK_BOBS), listOf(ANN, BOB)).count)
    }
}
