package app.mailcrane.ui.folders

import app.mailcrane.core.CoreEvent
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.core.ServerSearchResult
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.UNIFIED_FOLDER_ID
import app.mailcrane.ui.compose.DraftRequest
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.launch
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

private const val ACCOUNT = 3L
private const val OTHER_ACCOUNT = 4L

private fun folder(
    id: Long,
    name: String,
    role: FolderRole? = null,
    unread: Int = 0,
) = FolderSummary(id = id, displayName = name, role = role, depth = 0u, unreadCount = unread.toUInt())

private val INBOX = folder(1, "INBOX", FolderRole.INBOX, unread = 3)
private val SENT = folder(2, "Sent Items", FolderRole.SENT)
private val WORK = folder(5, "Work")
private val DRAFTS = folder(6, "Drafts", FolderRole.DRAFTS)

/** An account whose stored folders are [stored]; `refreshFolders` replaces them with [onServer]. */
private class FakeFolders(
    var stored: List<FolderSummary> = emptyList(),
    var onServer: List<FolderSummary> = stored,
) : MailboxCore {
    override val events = MutableSharedFlow<CoreEvent>(extraBufferCapacity = 16)
    var refreshGate: CompletableDeferred<Unit>? = null
    var refreshFailure: SyncErrorKind? = null
    var listFailure: SyncErrorKind? = null
    var messagesFailure: SyncErrorKind? = null

    /** The ids each folder (null: the Unified Inbox) still lists, for `stillListed`, and what was asked. */
    var listed: Map<Long?, Set<Long>> = emptyMap()
    val stillListedAsked = mutableListOf<Pair<Long?, List<Long>>>()
    var threadMessages: List<MessageSummary> = emptyList()

    override suspend fun stillListed(
        folderId: Long?,
        messageIds: List<Long>,
    ): List<Long> {
        messagesFailure?.let { throw SyncFailure.Failed(it) }
        stillListedAsked += folderId to messageIds
        return messageIds.filter { it in listed[folderId].orEmpty() }
    }

    /** The origin folder each conversation read was asked with (#2150). */
    val threadOriginsAsked = mutableListOf<Long?>()

    /** The ids each conversation read was asked to keep (#2905). */
    val threadKeepsAsked = mutableListOf<List<Long>>()

    override suspend fun listThreadMessages(
        threadId: Long,
        originFolderId: Long?,
        keep: List<Long>,
    ): List<MessageSummary> {
        threadOriginsAsked += originFolderId
        threadKeepsAsked += keep
        return threadMessages
    }

    /** The ids `draftToEdit` says are drafts in Drafts (#1043), copies of one there (#1245), and what was asked. */
    var drafts: Set<Long> = emptySet()
    var draftCopies: Map<Long, Long> = emptyMap()
    val draftAsked = mutableListOf<Long>()

    /** Thrown by `draftToEdit` instead of answering, such as a binding's internal error. */
    var draftError: Exception? = null

    override suspend fun draftToEdit(messageId: Long): Long? {
        draftAsked += messageId
        messagesFailure?.let { throw SyncFailure.Failed(it) }
        draftError?.let { throw it }
        return draftCopies[messageId] ?: messageId.takeIf { it in drafts }
    }

    var refreshCalls = 0

    /** Another account's folders (#1856), as each read finds them; a read throws while [otherFailures] is above 0. */
    var other: List<FolderSummary> = emptyList()
    var otherFailures = 0

    /** Holds the next read of [other] open, with what it found, until completed. */
    var otherGate: CompletableDeferred<Unit>? = null

    override suspend fun listFolders(accountId: Long): List<FolderSummary> {
        if (accountId == OTHER_ACCOUNT) {
            if (otherFailures > 0) {
                otherFailures--
                throw SyncFailure.Failed(SyncErrorKind.NETWORK)
            }
            val read = other
            otherGate?.let {
                otherGate = null
                it.await()
            }
            return read
        }
        assertEquals(ACCOUNT, accountId)
        listFailure?.let { throw SyncFailure.Failed(it) }
        return stored
    }

    override suspend fun swipeAction(
        messageId: Long,
        action: app.mailcrane.core.MessageAction,
        undoable: Boolean,
    ) = Unit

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

    override suspend fun undoAction(messageId: Long) = false

    override suspend fun refreshFolders(accountId: Long): Long? {
        refreshCalls++
        refreshGate?.await()
        refreshFailure?.let { throw SyncFailure.Failed(it) }
        stored = onServer
        return onServer.firstOrNull { it.role == FolderRole.INBOX }?.id
    }

    override suspend fun listMessages(
        folderId: Long,
        offset: Int,
        limit: Int,
    ): List<MessageSummary> {
        messagesFailure?.let { throw SyncFailure.Failed(it) }
        return emptyList()
    }

    override suspend fun syncFolder(folderId: Long) = Unit

    override suspend fun loadOlder(
        folderId: Long,
        count: Int,
    ): Int = 0
}

@OptIn(ExperimentalCoroutinesApi::class)
class FolderDrawerViewModelTest {
    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun anotherAccountsFoldersAreReadAgainAfterAnEvent() =
        runTest {
            // #1856 item 3: B's message open in A's mailbox; a folder added to B appears in Move without reopening.
            val core = FakeFolders(stored = listOf(INBOX))
            core.other = listOf(folder(20, "INBOX", FolderRole.INBOX))
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            val seen = mutableListOf<List<FolderSummary>>()
            val job = launch(UnconfinedTestDispatcher(testScheduler)) { vm.foldersFlow(OTHER_ACCOUNT).toList(seen) }
            assertEquals(listOf(listOf(folder(20, "INBOX", FolderRole.INBOX))), seen)
            core.other = listOf(folder(20, "INBOX", FolderRole.INBOX), folder(21, "Lists"))
            core.events.emit(CoreEvent.MessagesChanged(INBOX.id))
            assertEquals(listOf(folder(20, "INBOX", FolderRole.INBOX), folder(21, "Lists")), seen.last())
            job.cancel()
        }

    @Test
    fun anEventDuringTheFirstReadOfAnotherAccountsFoldersIsNotLost() =
        runTest {
            // Review of #2844: a sync of B stores a folder, and its event fires while the first read is still running.
            val core = FakeFolders(stored = listOf(INBOX))
            core.other = listOf(folder(20, "INBOX", FolderRole.INBOX))
            val gate = CompletableDeferred<Unit>()
            core.otherGate = gate
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            val seen = mutableListOf<List<FolderSummary>>()
            val job = launch(UnconfinedTestDispatcher(testScheduler)) { vm.foldersFlow(OTHER_ACCOUNT).toList(seen) }
            core.other = listOf(folder(20, "INBOX", FolderRole.INBOX), folder(21, "Lists"))
            core.events.emit(CoreEvent.MessagesChanged(INBOX.id))
            gate.complete(Unit)
            assertEquals(listOf(folder(20, "INBOX", FolderRole.INBOX), folder(21, "Lists")), seen.last())
            job.cancel()
        }

    @Test
    fun aFailedFirstReadOfAnotherAccountsFoldersIsTriedAgainOnTheNextEvent() =
        runTest {
            val core = FakeFolders(stored = listOf(INBOX))
            core.other = listOf(folder(20, "INBOX", FolderRole.INBOX))
            core.otherFailures = 1
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            val seen = mutableListOf<List<FolderSummary>>()
            val job = launch(UnconfinedTestDispatcher(testScheduler)) { vm.foldersFlow(OTHER_ACCOUNT).toList(seen) }
            assertTrue("a failed read shows nothing, not an empty list", seen.isEmpty())
            core.events.emit(CoreEvent.MessagesChanged(INBOX.id))
            assertEquals(listOf(listOf(folder(20, "INBOX", FolderRole.INBOX))), seen)
            job.cancel()
        }

    @Test
    fun showsStoredFoldersAtOnceWithTheInboxOpenWhileRefreshing() {
        val core = FakeFolders(stored = listOf(INBOX, SENT, WORK))
        core.refreshGate = CompletableDeferred()
        val vm = FolderDrawerViewModel(core, ACCOUNT)
        val state = vm.state.value
        assertFalse(state.isLoading)
        assertEquals(listOf(INBOX, SENT, WORK), state.folders)
        assertEquals(INBOX, state.selected)
        assertEquals(1, core.refreshCalls)
    }

    @Test
    fun firstRefreshLoadsTheFoldersAndOpensTheInbox() {
        val core = FakeFolders(onServer = listOf(INBOX, WORK))
        val gate = CompletableDeferred<Unit>()
        core.refreshGate = gate
        val vm = FolderDrawerViewModel(core, ACCOUNT)
        assertTrue(vm.state.value.isLoading)
        assertNull(vm.state.value.selected)
        gate.complete(Unit)
        assertFalse(vm.state.value.isLoading)
        assertEquals(listOf(INBOX, WORK), vm.state.value.folders)
        assertEquals(INBOX.id, vm.state.value.selectedFolderId)
    }

    @Test
    fun allInboxesIsTheFirstStateWhenTheAppOpensThere() {
        // #373 QA: the first cold start after choosing All inboxes showed an inbox. The start destination is
        // part of the view model's first state, before any folder is read or the screen draws.
        val core = FakeFolders(stored = listOf(INBOX, SENT), onServer = listOf(INBOX, SENT))
        val gate = CompletableDeferred<Unit>()
        core.refreshGate = gate
        val vm = FolderDrawerViewModel(core, ACCOUNT, UNIFIED_FOLDER_ID)
        assertEquals(UNIFIED_FOLDER_ID, vm.state.value.selectedFolderId)
        gate.complete(Unit)
        assertEquals("the refresh keeps it", UNIFIED_FOLDER_ID, vm.state.value.selectedFolderId)
    }

    @Test
    fun aStartFolderGivenAtCreationOpensOnceTheFoldersAreRead() {
        val core = FakeFolders(onServer = listOf(INBOX, SENT, WORK))
        val gate = CompletableDeferred<Unit>()
        core.refreshGate = gate
        val vm = FolderDrawerViewModel(core, ACCOUNT, WORK.id)
        gate.complete(Unit)
        assertEquals(WORK, vm.state.value.selected)
        // Already read: at once.
        val stored = FolderDrawerViewModel(FakeFolders(stored = listOf(INBOX, SENT)), ACCOUNT, SENT.id)
        assertEquals(SENT, stored.state.value.selected)
    }

    @Test
    fun theStartFolderOpensOnceTheFoldersAreRead() {
        // #373: a cold start, nothing stored yet; "Last used" asks for Sent before the folders arrive.
        val core = FakeFolders(onServer = listOf(INBOX, SENT, WORK))
        val gate = CompletableDeferred<Unit>()
        core.refreshGate = gate
        val vm = FolderDrawerViewModel(core, ACCOUNT)
        vm.startIn(SENT.id)
        gate.complete(Unit)
        assertEquals(SENT, vm.state.value.selected)
    }

    @Test
    fun theStartFolderOpensWhenTheFoldersAreAlreadyRead() {
        val vm = FolderDrawerViewModel(FakeFolders(stored = listOf(INBOX, SENT, WORK)), ACCOUNT)
        vm.startIn(WORK.id)
        assertEquals(WORK, vm.state.value.selected)
    }

    @Test
    fun aStartFolderThatIsGoneLeavesTheInboxOpen() {
        // #373: deleted or renamed away since: the account's inbox instead.
        val core = FakeFolders(onServer = listOf(INBOX, SENT))
        val gate = CompletableDeferred<Unit>()
        core.refreshGate = gate
        val vm = FolderDrawerViewModel(core, ACCOUNT)
        vm.startIn(WORK.id)
        gate.complete(Unit)
        assertEquals(INBOX, vm.state.value.selected)
        val stored = FolderDrawerViewModel(FakeFolders(stored = listOf(INBOX, SENT)), ACCOUNT)
        stored.startIn(WORK.id)
        assertEquals(INBOX, stored.state.value.selected)
    }

    @Test
    fun leavingAllInboxesOpensTheAccountsInbox() {
        val vm = FolderDrawerViewModel(FakeFolders(stored = listOf(INBOX, SENT, WORK)), ACCOUNT)
        vm.select(UNIFIED_FOLDER_ID)
        assertEquals(UNIFIED_FOLDER_ID, vm.state.value.selectedFolderId)
        vm.openInbox()
        assertEquals(INBOX, vm.state.value.selected)
    }

    @Test
    fun choosingAFolderOpensIt() {
        val vm = FolderDrawerViewModel(FakeFolders(stored = listOf(INBOX, SENT, WORK)), ACCOUNT)
        vm.select(WORK.id)
        assertEquals(WORK, vm.state.value.selected)
        vm.select(404L) // Not one of the account's folders, so ignored.
        assertEquals(WORK, vm.state.value.selected)
    }

    @Test
    fun unreadCountsFollowCoreEvents() {
        val core = FakeFolders(stored = listOf(INBOX, WORK))
        val vm = FolderDrawerViewModel(core, ACCOUNT)
        vm.select(WORK.id)
        core.stored = listOf(INBOX.copy(unreadCount = 2u), WORK)
        core.events.tryEmit(CoreEvent.MessagesChanged(INBOX.id))
        assertEquals(
            2u,
            vm.state.value.folders
                .first()
                .unreadCount,
        )
        core.stored = listOf(INBOX.copy(unreadCount = 0u), WORK)
        core.events.tryEmit(CoreEvent.FolderChanged(INBOX.id))
        assertEquals(
            0u,
            vm.state.value.folders
                .first()
                .unreadCount,
        )
        // The open folder stays open.
        assertEquals(WORK.id, vm.state.value.selectedFolderId)
    }

    @Test
    fun openFolderThatDisappearsFallsBackToTheInbox() {
        val core = FakeFolders(stored = listOf(INBOX, WORK))
        val vm = FolderDrawerViewModel(core, ACCOUNT)
        vm.select(WORK.id)
        core.stored = listOf(INBOX)
        core.events.tryEmit(CoreEvent.FolderChanged(WORK.id))
        assertEquals(INBOX.id, vm.state.value.selectedFolderId)
    }

    @Test
    fun accountWithoutAnInboxOpensItsFirstFolder() {
        val vm = FolderDrawerViewModel(FakeFolders(onServer = listOf(SENT, WORK)), ACCOUNT)
        assertEquals(SENT.id, vm.state.value.selectedFolderId)
    }

    @Test
    fun failedRefreshKeepsStoredFolders() {
        val core = FakeFolders(stored = listOf(INBOX, WORK))
        core.refreshFailure = SyncErrorKind.NETWORK
        val vm = FolderDrawerViewModel(core, ACCOUNT)
        assertNull(vm.state.value.loadError)
        assertEquals(INBOX, vm.state.value.selected)
    }

    @Test
    fun failedFirstRefreshShowsTheErrorAndRetryRecovers() {
        val core = FakeFolders(onServer = listOf(INBOX))
        core.refreshFailure = SyncErrorKind.AUTH
        val vm = FolderDrawerViewModel(core, ACCOUNT)
        assertFalse(vm.state.value.isLoading)
        assertEquals(SyncErrorKind.AUTH, vm.state.value.loadError)
        assertNull(vm.state.value.selected)

        core.refreshFailure = null
        vm.retry()
        assertNull(vm.state.value.loadError)
        assertEquals(INBOX, vm.state.value.selected)
    }

    @Test
    fun unreadableDatabaseWithNoFoldersShowsTheError() {
        val core = FakeFolders(onServer = listOf(INBOX))
        core.listFailure = SyncErrorKind.STORAGE
        val vm = FolderDrawerViewModel(core, ACCOUNT)
        assertFalse(vm.state.value.isLoading)
        assertEquals(SyncErrorKind.STORAGE, vm.state.value.loadError)
    }

    @Test
    fun accountWithNoFoldersIsNotLoadingAndHasNoError() {
        val vm = FolderDrawerViewModel(FakeFolders(), ACCOUNT)
        assertFalse(vm.state.value.isLoading)
        assertNull(vm.state.value.loadError)
        assertNull(vm.state.value.selected)
    }

    @Test
    fun aListThatCantBeReadAfterAMoveGivesNoNeighbour() =
        runTest {
            // #566 review: a failed read must not crash the app; empty means the list shows.
            val core = FakeFolders(stored = listOf(INBOX))
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            core.messagesFailure = SyncErrorKind.STORAGE
            assertEquals(emptyList<Long>(), vm.idsNow(Origin(INBOX.id, null, listOf(10L, 20L)), listOf(10L)))
        }

    @Test
    fun aFolderNeighbourIsAskedAboutDirectlyHoweverMuchMailArrived() =
        runTest {
            // #580: the neighbour (id 7) now sits under more than 50 new messages; the old window of the newest
            // `shown + 50` missed it. Asked about by id, it is still there; the one moved away (8) isn't.
            val core = FakeFolders(stored = listOf(INBOX))
            core.listed = mapOf(INBOX.id to setOf(7L) + (100L..200L).toSet())
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            assertEquals(listOf(7L), vm.idsNow(Origin(INBOX.id, null, listOf(7L, 9L, 8L)), listOf(7L, 8L)))
            assertEquals(listOf(INBOX.id to listOf(7L, 8L)), core.stillListedAsked)
        }

    @Test
    fun aUnifiedInboxNeighbourIsAskedAboutAcrossTheInboxes() =
        runTest {
            val core = FakeFolders(stored = listOf(INBOX))
            core.listed = mapOf(null to setOf(3L))
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            assertEquals(listOf(3L), vm.idsNow(Origin(UNIFIED_FOLDER_ID, null, listOf(3L, 4L)), listOf(3L)))
            assertEquals(listOf<Pair<Long?, List<Long>>>(null to listOf(3L)), core.stillListedAsked)
        }

    @Test
    fun aConversationIsStillReadWhole() =
        runTest {
            val core = FakeFolders(stored = listOf(INBOX))
            core.threadMessages = listOf(5L, 6L).map(::summaryOf)
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            assertEquals(listOf(5L, 6L), vm.idsNow(Origin(INBOX.id, 9, listOf(5L, 20L, 6L)), listOf(5L, 6L)))
            assertTrue("a conversation is read whole, not asked about", core.stillListedAsked.isEmpty())
            // #2905: read keeping the neighbours, so one just read is there in a read at the cap.
            assertEquals(listOf(listOf(5L, 6L)), core.threadKeepsAsked)
        }

    @Test
    fun aConversationIsReadFromTheFolderItWasOpenedFrom() =
        runTest {
            // #2150: a Trash conversation's neighbours are its Trash messages, read as the screen read them; the
            // Unified Inbox asks with no folder.
            val trash = folder(8, "Trash", FolderRole.TRASH)
            val core = FakeFolders(stored = listOf(INBOX, trash))
            core.threadMessages = listOf(5L, 6L).map(::summaryOf)
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            vm.idsNow(Origin(trash.id, 9, listOf(5L, 6L)), listOf(5L))
            vm.idsNow(Origin(INBOX.id, 9, listOf(5L, 6L)), listOf(5L))
            vm.idsNow(Origin(UNIFIED_FOLDER_ID, 9, listOf(5L, 6L)), listOf(5L))
            assertEquals(listOf(trash.id, INBOX.id, null), core.threadOriginsAsked)
        }

    // #1043: a draft opens in compose from every entry point, not only from the Drafts folder's list.
    private fun editing(id: Long) = MessageOpening.Edit(DraftRequest(messageId = id))

    @Test
    fun aRowOfTheDraftsListOpensInComposeEvenIfTheLookupFails() =
        runTest {
            val core = FakeFolders(stored = listOf(INBOX, DRAFTS))
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            vm.select(DRAFTS.id)
            core.messagesFailure = SyncErrorKind.STORAGE
            assertEquals(editing(40L), vm.opening(40L, OpenedFrom.LIST))
            assertEquals(emptyList<Long>(), core.draftAsked)
        }

    @Test
    fun aDraftFoundBySearchOpensInCompose() =
        runTest {
            // QA's case on #989: reached from somewhere other than the Drafts folder's list.
            val core = FakeFolders(stored = listOf(INBOX, DRAFTS))
            core.drafts = setOf(40L)
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            assertEquals(editing(40L), vm.opening(40L, OpenedFrom.SEARCH))
            assertEquals(MessageOpening.Read(41L), vm.opening(41L, OpenedFrom.SEARCH))
        }

    @Test
    fun searchFromTheDraftsFolderStillAsksAboutEachHit() =
        runTest {
            // Search reaches other folders too: a hit outside Drafts reads, even with Drafts shown.
            val core = FakeFolders(stored = listOf(INBOX, DRAFTS))
            core.drafts = setOf(40L)
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            vm.select(DRAFTS.id)
            assertEquals(editing(40L), vm.opening(40L, OpenedFrom.SEARCH))
            assertEquals(MessageOpening.Read(41L), vm.opening(41L, OpenedFrom.SEARCH))
        }

    @Test
    fun aCopyOutsideDraftsEditsTheDraftsCopy() =
        runTest {
            // #1245 review: Gmail's Starred or label copy of a draft, found by search, edits the one in Drafts, so
            // the save replaces it and sending expunges it, not the Starred copy.
            val core = FakeFolders(stored = listOf(INBOX, DRAFTS))
            core.draftCopies = mapOf(50L to 40L)
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            assertEquals(editing(40L), vm.opening(50L, OpenedFrom.SEARCH))
            assertEquals(editing(40L), vm.opening(50L, OpenedFrom.THREAD))
        }

    @Test
    fun aDraftInAConversationOpensInCompose() =
        runTest {
            val core = FakeFolders(stored = listOf(INBOX, DRAFTS))
            core.drafts = setOf(40L)
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            assertEquals(editing(40L), vm.opening(40L, OpenedFrom.THREAD))
            assertEquals(MessageOpening.Read(41L), vm.opening(41L, OpenedFrom.THREAD))
        }

    @Test
    fun aDraftListedInAllInboxesOpensInCompose() =
        runTest {
            // Flagged \Draft in an inbox, with a copy in Drafts: All inboxes reads as an inbox, so the core is asked.
            val core = FakeFolders(stored = listOf(INBOX, DRAFTS))
            core.drafts = setOf(40L)
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            vm.select(UNIFIED_FOLDER_ID)
            assertEquals(editing(40L), vm.opening(40L, OpenedFrom.LIST))
            assertEquals(MessageOpening.Read(41L), vm.opening(41L, OpenedFrom.LIST))
        }

    @Test
    fun aDraftCopyInAFolderWithoutTheDraftsRoleEditsTheDraftsCopy() =
        runTest {
            // A folder without the Drafts role: the core decides. A \Draft message with a copy in Drafts edits that
            // copy; with none it reads (#1245 review, Store::draft_to_edit).
            val core = FakeFolders(stored = listOf(INBOX, WORK, DRAFTS))
            core.draftCopies = mapOf(40L to 45L)
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            vm.select(WORK.id)
            assertEquals(editing(45L), vm.opening(40L, OpenedFrom.LIST))
            assertEquals(MessageOpening.Read(41L), vm.opening(41L, OpenedFrom.LIST))
        }

    @Test
    fun aStoreThatCantBeReadOpensTheMessageToRead() =
        runTest {
            val core = FakeFolders(stored = listOf(INBOX))
            core.drafts = setOf(40L)
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            core.messagesFailure = SyncErrorKind.STORAGE
            assertEquals(MessageOpening.Read(40L), vm.opening(40L, OpenedFrom.SEARCH))
        }

    @Test
    fun anyOtherLookupErrorOpensTheMessageToReadNotACrash() =
        runTest {
            // #1043 self-review: the tap's coroutine has no handler, so nothing may escape it.
            val core = FakeFolders(stored = listOf(INBOX))
            core.drafts = setOf(40L)
            core.draftError = IllegalStateException("binding")
            val vm = FolderDrawerViewModel(core, ACCOUNT)
            assertEquals(MessageOpening.Read(40L), vm.opening(40L, OpenedFrom.THREAD))
        }
}

private fun summaryOf(id: Long) =
    MessageSummary(
        priority = Priority.NORMAL,
        id = id,
        fromName = "Ann",
        fromAddr = "ann@example.org",
        subject = "Message $id",
        snippet = "",
        date = id,
        isSeen = true,
        isFlagged = false,
        hasAttachments = false,
    )
