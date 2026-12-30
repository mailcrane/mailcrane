package app.mailcrane.ui.conversation

import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.ActionFailure
import app.mailcrane.core.ArrivalKey
import app.mailcrane.core.BulkSelection
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.MessageAction
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.NO_FILTERS
import app.mailcrane.core.Priority
import app.mailcrane.core.SearchFlag
import app.mailcrane.core.ServerSearchResult
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.ThreadMessageList
import app.mailcrane.core.UNDO_WINDOW_MS
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.settings.GatedAppSettings
import app.mailcrane.settings.SwipeAction
import app.mailcrane.ui.components.first
import app.mailcrane.ui.message.removeDocument
import app.mailcrane.ui.messagelist.TestUndoClock
import app.mailcrane.ui.messagelist.UndoHandOff
import app.mailcrane.ui.messagelist.UndoOffer
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableSharedFlow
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

internal const val THREAD = 5L
internal const val ACCOUNT = 3L
internal const val INBOX = 10L
internal const val ARCHIVE = 11L
internal const val PROJECTS = 12L
internal const val TRASH = 20L
internal const val SPAM = 21L

/**
 * A conversation of two messages in the Inbox, as the core lists it: each message with its real account
 * and folder (#571). Records swipes and the accounts whose folders were read.
 */
internal class FakeThreadCore : MailboxCore {
    override val events = MutableSharedFlow<CoreEvent>(extraBufferCapacity = 16)
    var thread = listOf(threadMessage(1), threadMessage(2))
    val swiped = mutableListOf<Triple<Long, MessageAction, Boolean>>()
    val foldersAsked = mutableListOf<Long>()
    var actionFailure: ActionFailure? = null

    /** A delete swipe takes the message out of the conversation, as moving it to Trash does. */
    var deleteRemoves = false

    var folders =
        listOf(
            FolderSummary(INBOX, "INBOX", FolderRole.INBOX, 0u, 0u, canTakeMoves = true),
            FolderSummary(ARCHIVE, "Archive", FolderRole.ARCHIVE, 0u, 0u, canTakeMoves = true),
            FolderSummary(PROJECTS, "Projects", null, 0u, 0u, canTakeMoves = true),
            FolderSummary(13, "Outbox", null, 0u, 0u, canTakeMoves = false),
        )

    /** When set, reading the conversation fails as a busy database would. */
    var readFailure: SyncFailure? = null

    /** When set, the first read returns what it saw and then waits for this, as a slow one would (#987). */
    var firstReadGate: kotlinx.coroutines.CompletableDeferred<Unit>? = null
    private var reads = 0

    /**
     * What the core reads from a Trash or Spam conversation row (#2150): that folder's messages of [THREAD]. Read
     * with no origin, or any other, it is [thread], which, as the core's, leaves Trash and Spam out.
     */
    var inFolder: Map<Long, List<MessageSummary>> = emptyMap()

    /** The origin folder of each read. */
    val originsAsked = mutableListOf<Long?>()

    /** The ids each read was asked to keep (#2905). */
    val keepsAsked = mutableListOf<List<Long>>()

    override suspend fun listThreadMessages(
        threadId: Long,
        originFolderId: Long?,
        keep: List<Long>,
    ): List<MessageSummary> {
        readFailure?.let { throw it }
        originsAsked += originFolderId
        keepsAsked += keep
        val seen =
            when {
                threadId != THREAD -> emptyList()
                originFolderId != null && originFolderId in inFolder -> inFolder.getValue(originFolderId)
                else -> thread
            }
        if (reads++ == 0) firstReadGate?.await()
        return seen
    }

    /**
     * The older messages the core leaves out of a read (#2935, #2931), unless kept: counted, and paged in 250 at
     * a time from where the read's run from the newest ends, as the core does.
     */
    var leftOutOfRead: List<MessageSummary> = emptyList()

    /** Where each page was asked to start, and the ids it was asked to leave out (#2931). */
    val pagesAsked = mutableListOf<Pair<ArrivalKey, List<Long>>>()

    /** When set, a page fails as a busy database would (#2931). */
    var pageFailure: SyncFailure? = null

    /** When set, a page waits for this, as a slow one would (#2931 self-review). */
    var pageGate: kotlinx.coroutines.CompletableDeferred<Unit>? = null

    override suspend fun readConversation(
        threadId: Long,
        originFolderId: Long?,
        keep: List<Long>,
    ): ThreadMessageList {
        val read = listThreadMessages(threadId, originFolderId, keep)
        val kept = keep.toHashSet()
        val out = leftOutOfRead.filter { it.id !in kept }
        val all = (read + leftOutOfRead.filter { it.id in kept }).sortedWith(compareBy({ it.date }, { it.id }))
        val next = all.minWithOrNull(compareBy({ it.arrival }, { it.id }))?.takeIf { out.isNotEmpty() }
        return ThreadMessageList(all, out.size.toUInt(), next?.let { ArrivalKey(it.arrival, it.id) })
    }

    override suspend fun listOlderThreadMessages(
        threadId: Long,
        originFolderId: Long?,
        before: ArrivalKey,
        keep: List<Long>,
    ): ThreadMessageList {
        pageGate?.await()
        pageFailure?.let { throw it }
        pagesAsked += before to keep
        val kept = keep.toHashSet()
        val older =
            leftOutOfRead
                .filter { it.id !in kept && !arrivedAfter(it, before) && it.id != before.id }
                .sortedWith(compareBy<MessageSummary>({ it.arrival }, { it.id }).reversed())
        val page = older.take(OLDER_PAGE)
        val next = page.lastOrNull()?.takeIf { older.size > page.size }?.let { ArrivalKey(it.arrival, it.id) }
        return ThreadMessageList(
            page.sortedWith(compareBy({ it.date }, { it.id })),
            (older.size - page.size).toUInt(),
            next,
        )
    }

    /** When set, a swipe's core call throws it: not a refusal the app knows, such as a cancel (#1612). */
    var swipeThrows: Throwable? = null

    /** When set, a swipe's core call waits for it, as a slow one would (#815). */
    var swipeGate: kotlinx.coroutines.CompletableDeferred<Unit>? = null

    override suspend fun swipeAction(
        messageId: Long,
        action: MessageAction,
        undoable: Boolean,
    ) {
        swipeGate?.await()
        swipeThrows?.let { throw it }
        actionFailure?.let { throw it }
        swiped += Triple(messageId, action, undoable)
        if (deleteRemoves && action == MessageAction.Delete) {
            thread = thread.filter { it.id != messageId }
            inFolder = inFolder.mapValues { (_, messages) -> messages.filter { it.id != messageId } }
            events.tryEmit(CoreEvent.MessagesChanged(INBOX))
        }
    }

    /** The messages Undo was asked for. */
    val undoAsked = mutableListOf<Long>()

    override suspend fun undoAction(messageId: Long): Boolean {
        undoAsked += messageId
        return true
    }

    /** What [countDeletedForGood] says: 1 for a message in Trash, whose Delete is for good (#1383). */
    var deletedForGood = 0

    /** When set, the for-good check waits for it, as a slow one would. */
    var countGate: kotlinx.coroutines.CompletableDeferred<Unit>? = null

    override suspend fun countDeletedForGood(selection: BulkSelection): Int {
        countGate?.await()
        return deletedForGood
    }

    override suspend fun listFolders(accountId: Long): List<FolderSummary> {
        foldersAsked += accountId
        return if (accountId == ACCOUNT) folders else emptyList()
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

    override suspend fun searchMessages(
        accountId: Long,
        folderId: Long?,
        query: String,
        limit: Int,
        offset: Int,
    ) = emptyList<MessageSummary>()

    override suspend fun searchServer(
        folderId: Long,
        query: String,
    ) = ServerSearchResult(false, 0u, emptyList())

    override suspend fun searchAllAccounts(
        query: String,
        limit: Int,
        offset: Int,
    ) = emptyList<MessageSummary>()

    override fun searchFilters(query: String) = NO_FILTERS

    override fun searchWithFlag(
        query: String,
        flag: SearchFlag,
        on: Boolean,
    ) = query

    override fun searchWithoutFrom(query: String) = query

    override fun searchWithAccount(
        query: String,
        account: String?,
    ) = query
}

/** A page of older messages (`OLDER_PAGE` in `mailcrane-ffi`, #2931). */
private const val OLDER_PAGE = 250

internal fun threadMessage(
    id: Long,
    folder: Long = INBOX,
) = MessageSummary(
    priority = Priority.NORMAL,
    id = id,
    fromName = "Ana",
    fromAddr = "ana@example.org",
    subject = "Lunch",
    snippet = "",
    date = 1_000 + id,
    isSeen = true,
    isFlagged = false,
    hasAttachments = false,
    accountId = ACCOUNT,
    folderId = folder,
)

/** Swipes on the messages inside a conversation (#571). */
@OptIn(ExperimentalCoroutinesApi::class)
class ConversationViewModelTest {
    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    /** #1846: only a read made during this visit counts; a rotation keeps the visit, a close ends it. */
    @Test
    fun aCloseEndsTheVisitsReadAndARotationKeepsIt() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            assertTrue("the first read counts", vm.readThisVisit.value)
            vm.shown()
            assertTrue("a rotation (no close) keeps it", vm.readThisVisit.value)
            vm.close()
            assertFalse("the last visit's list is no longer this visit's", vm.readThisVisit.value)
            vm.shown()
            assertTrue("the reopen's read counts", vm.readThisVisit.value)
        }

    /** #1846: a read still running when the conversation closes never counts for a later visit. */
    @Test
    fun aReadFinishingAfterACloseDoesntCount() =
        runTest {
            val gate = kotlinx.coroutines.CompletableDeferred<Unit>()
            val core = FakeThreadCore().apply { firstReadGate = gate }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            assertFalse(vm.readThisVisit.value)
            vm.close()
            gate.complete(Unit)
            assertFalse("read before the close", vm.readThisVisit.value)
        }

    /** #1135: asked twice for one offer (the tap's click, then the snackbar's coroutine), Undo runs once. */
    @Test
    fun anUndoAskedTwiceRunsOnceAndIsNoLongerOffered() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.swipe(threadMessage(2), SwipeAction.DELETE)
            val offer = vm.undo.value.offer!!
            vm.undoOnce(offer)
            vm.undoOnce(offer)
            assertEquals(listOf(2L), core.undoAsked)
            assertNull("not offered again after a rotation", vm.undo.value.offer)
        }

    /** #1870 review: Undo of an applied archive gives the card back at once, not when the hold's timer ends. */
    @Test
    fun anUndoLetsGoOfTheHoldAtOnce() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.archiveInline(threadMessage(2))
            assertEquals("archived, its row waits to drop", setOf(2L), vm.held.value)
            vm.undoOnce(vm.undo.value.offer!!)
            testScheduler.runCurrent()
            assertTrue("undone: the card is back before the timer", vm.held.value.isEmpty())
        }

    @Test
    fun aDeleteSwipeRunsThroughTheCoreAndOffersUndoOnce() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.swipe(threadMessage(2), SwipeAction.DELETE)
            assertEquals(listOf(Triple(2L, MessageAction.Delete, true)), core.swiped)
            val offer = vm.undo.value.offer
            assertEquals(UndoOffer(2, SwipeAction.DELETE, 0), offer)
            assertEquals("nothing still waiting for the core", 0, vm.undo.value.inFlight)
            vm.offerDone(offer!!)
            assertNull("shown once, then gone: nothing left for the next opening", vm.undo.value.offer)
        }

    @Test
    fun readAndFlagSwipesGoByTheMessage() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.swipe(threadMessage(1), SwipeAction.READ_UNREAD)
            vm.swipe(threadMessage(1).copy(isFlagged = true), SwipeAction.FLAG)
            assertEquals(
                listOf(Triple(1L, MessageAction.MarkUnread, false), Triple(1L, MessageAction.Unflag, false)),
                core.swiped,
            )
            assertNull("no Undo for read and flag", vm.undo.value.offer)
        }

    /** Criterion 1: the picker lists the message's real account's folders, not an empty list. */
    @Test
    fun aMoveSwipeOffersTheMessagesAccountFoldersExceptItsOwnThenMoves() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.swipe(threadMessage(2), SwipeAction.MOVE)
            assertEquals(listOf(ACCOUNT), core.foldersAsked)
            val (messageId, offered) = vm.moveTargets.value!!
            assertEquals(2L, messageId)
            assertEquals(
                "folders that take moves, without the message's own (the Inbox)",
                listOf(ARCHIVE, PROJECTS),
                offered.map { it.id },
            )
            assertTrue("nothing moved before a pick", core.swiped.isEmpty())
            vm.move(PROJECTS)
            assertEquals(listOf(Triple(2L, MessageAction.Move(PROJECTS), false)), core.swiped)
            assertNull("the dialog closes", vm.moveTargets.value)
        }

    /**
     * Criterion 2: archive moves a message that isn't archived, and only then says "Archived". An archived
     * one is the core's to refuse (#579): its answer is said, with no "Archived" and no Undo.
     */
    @Test
    fun archiveMovesAnInboxMessageAndLeavesAnArchivedOneAlone() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            core.actionFailure = ActionFailure.AlreadyArchived()
            vm.swipe(threadMessage(1, folder = ARCHIVE), SwipeAction.ARCHIVE)
            assertEquals(R.string.conversation_already_archived, vm.notices.first())
            assertNull("no \"Archived\"", vm.undo.value.offer)
            core.actionFailure = null

            vm.swipe(threadMessage(2), SwipeAction.ARCHIVE)
            assertEquals(listOf(Triple(2L, MessageAction.Archive, true)), core.swiped)
            assertEquals(UndoOffer(2, SwipeAction.ARCHIVE, 0), vm.undo.value.offer)
        }

    /** #572 review: folders are read fresh, so one created after the first Move is offered on the next. */
    @Test
    fun aFolderCreatedAfterTheFirstMoveIsOffered() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.swipe(threadMessage(2), SwipeAction.MOVE)
            vm.cancelMove()
            core.folders = core.folders + FolderSummary(14, "Receipts", null, 0u, 0u, canTakeMoves = true)
            vm.swipe(threadMessage(2), SwipeAction.MOVE)
            val (_, offered) = vm.moveTargets.value!!
            assertTrue(offered.any { it.id == 14L })
        }

    /** #798 review: a failed first read is said, with Try again, instead of loading forever. */
    @Test
    fun aFailedFirstReadIsSaidAndTryAgainLoads() =
        runTest {
            val core = FakeThreadCore().apply { readFailure = SyncFailure.Failed(SyncErrorKind.STORAGE) }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            assertEquals("not empty: nothing was read", null, vm.messages.value)
            assertTrue(vm.loadFailed.value)
            core.readFailure = null
            vm.retryLoad()
            assertTrue("loaded", !vm.messages.value.isNullOrEmpty())
            assertTrue(!vm.loadFailed.value)
        }

    /** #2005: a reopen whose reread fails shows the list from before the close, with the notice, not the error. */
    @Test
    fun aFailedRereadOnAReopenKeepsTheListFromBeforeTheClose() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            val before = vm.messages.value
            assertTrue("loaded", !before.isNullOrEmpty())
            vm.close()
            core.readFailure = SyncFailure.Failed(SyncErrorKind.BUSY)
            vm.shown()
            assertEquals("the list from before the close", before, vm.messages.value)
            assertTrue(vm.loadFailed.value)
            assertFalse("not this visit's read: an empty one would never close it (#1846)", vm.readThisVisit.value)
            assertEquals(R.string.sync_error_busy, vm.notices.first())
            core.readFailure = null
            vm.retryLoad()
            assertTrue(vm.readThisVisit.value)
            assertFalse(vm.loadFailed.value)
        }

    /** #2005: a reopen whose reread succeeds shows the new list, as #1612 has it. */
    @Test
    fun aReopenThatReadsAgainShowsTheNewList() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.close()
            core.thread = core.thread + threadMessage(99)
            vm.shown()
            assertEquals(core.thread, vm.messages.value)
            assertFalse(vm.loadFailed.value)
        }

    /** #2005: an empty list is not put back: a failed reread shows the error and Try again, never a blank screen. */
    @Test
    fun anEmptyListIsNotPutBackAfterAFailedReread() =
        runTest {
            val core = FakeThreadCore().apply { thread = emptyList() }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.close()
            core.readFailure = SyncFailure.Failed(SyncErrorKind.BUSY)
            vm.shown()
            assertNull(vm.messages.value)
            assertTrue(vm.loadFailed.value)
            assertFalse(vm.readThisVisit.value)
        }

    /** #987: the newest read wins from the first one on: a slow first read can't overwrite a newer list. */
    @Test
    fun aSlowFirstReadDoesNotOverwriteANewerOne() =
        runTest {
            val gate = kotlinx.coroutines.CompletableDeferred<Unit>()
            val core = FakeThreadCore().apply { firstReadGate = gate }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            // The first read saw two messages and is still running; then one moved away.
            core.thread = listOf(threadMessage(1))
            core.events.tryEmit(CoreEvent.MessagesChanged(1))
            assertEquals("the newer read is shown", listOf(threadMessage(1)), vm.messages.value)
            gate.complete(Unit)
            assertEquals("the first read was cancelled", listOf(threadMessage(1)), vm.messages.value)
        }

    /** #781: a failed read keeps what is shown and says so; it never empties (and so closes) the conversation. */
    @Test
    fun aFailedReadNeverEmptiesTheConversation() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            val shown = vm.messages.value
            assertTrue("loaded", !shown.isNullOrEmpty())
            core.readFailure = SyncFailure.Failed(SyncErrorKind.BUSY)
            core.events.tryEmit(CoreEvent.MessagesChanged(1))
            assertEquals("still shown", shown, vm.messages.value)
            assertEquals(R.string.sync_error_busy, vm.notices.first())
            core.readFailure = null
            core.thread = listOf(threadMessage(1))
            core.events.tryEmit(CoreEvent.MessagesChanged(1))
            assertEquals("the recovery read ran", listOf(threadMessage(1)), vm.messages.value)
        }

    /** #572 review, on the monotonic clock (#656): an Undo left over past its window has no time left. */
    @Test
    fun anOfferPastTheUndoWindowIsStale() {
        val clock = TestUndoClock(1_000)
        val vm = ConversationViewModel(FakeThreadCore(), FakeAppSettings(), THREAD, clock)
        val offer = UndoOffer(2, SwipeAction.DELETE, 1_000)
        clock.now = 1_000 + UNDO_WINDOW_MS - 1
        assertEquals(1L, vm.undoTimeLeft(offer))
        clock.now = 1_000 + UNDO_WINDOW_MS
        assertEquals(0L, vm.undoTimeLeft(offer))
    }

    @Test
    fun aNoticeIsHeldUntilAScreenHasShownIt() =
        runTest {
            // #1149: a notice posted while no screen is collecting (a rotation) is still there for the next one.
            val core = FakeThreadCore().apply { actionFailure = ActionFailure.NoArchiveFolder() }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.swipe(threadMessage(1), SwipeAction.ARCHIVE)
            assertEquals(
                listOf(R.string.action_no_archive_folder),
                vm.notices.items.value
                    .map { it.value },
            )
            vm.notices.first()
            assertTrue(
                vm.notices.items.value
                    .isEmpty(),
            )
        }

    @Test
    fun aRefusedSwipeSaysWhyAndOffersNoUndo() =
        runTest {
            val core = FakeThreadCore().apply { actionFailure = ActionFailure.NoArchiveFolder() }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.swipe(threadMessage(1), SwipeAction.ARCHIVE)
            assertEquals(R.string.action_no_archive_folder, vm.notices.first())
            assertNull(vm.undo.value.offer)
            assertEquals(0, vm.undo.value.inFlight)
        }

    @Test
    fun noSwipeBeforeTheSwipeSettingsAreRead() {
        // #696, as in the list: a conversation's swipes wait for the stored settings.
        val settings = GatedAppSettings()
        kotlinx.coroutines.runBlocking { settings.stored.setSwipeRight(SwipeAction.DELETE) }
        val vm = ConversationViewModel(FakeThreadCore(), settings, THREAD, TestUndoClock())
        assertNull(vm.swipes.value)
        settings.open()
        assertEquals(SwipeAction.DELETE to SwipeAction.ARCHIVE, vm.swipes.value)
    }

    /** #1383: the newest message and every unread one open expanded; the rest are collapsed. */
    @Test
    fun theNewestAndTheUnreadOpenExpanded() =
        runTest {
            val core =
                FakeThreadCore().apply {
                    thread = listOf(threadMessage(1), threadMessage(2).copy(isSeen = false), threadMessage(3))
                }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            assertEquals(setOf(2L, 3L), vm.expanded.value)
        }

    /**
     * #1383: a later read expands only messages new to it that are unread or the newest. One collapsed by the user
     * stays collapsed, and none is dropped, so a message an Undo brings back shows as it was.
     */
    @Test
    fun aReloadExpandsOnlyNewUnreadOrNewestMessagesAndDropsNone() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            assertEquals(setOf(2L), vm.expanded.value)
            vm.toggle(1)
            vm.toggle(2)
            assertEquals(setOf(1L), vm.expanded.value)

            // Message 2 leaves (deleted), then a reply and an unread message arrive, then 2 comes back (Undo).
            core.thread = listOf(threadMessage(1))
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            core.thread =
                listOf(threadMessage(1), threadMessage(4).copy(isSeen = false), threadMessage(5), threadMessage(6))
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            assertEquals("the unread one and the newest", setOf(1L, 4L, 6L), vm.expanded.value)

            core.thread = listOf(threadMessage(1), threadMessage(2)) + core.thread.drop(1)
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            assertEquals("2 comes back collapsed, as it was", setOf(1L, 4L, 6L), vm.expanded.value)
        }

    /**
     * #2905 self-review: in a conversation read at the cap, one leaving lets an older, unread message into the
     * read. It never showed, but it didn't arrive, so it isn't expanded; a reply that does arrive still is.
     */
    @Test
    fun aReadAtTheCapExpandsNoOlderMessageItRefillsWith() =
        runTest {
            val core = FakeThreadCore()
            core.thread = (101L..600L).map { threadMessage(it) }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            val atOpen = vm.expanded.value

            // 550 is deleted; the read refills with 100, older than everything shown. Read: an unread one would
            // have been read already, with the older unread ones.
            core.thread = listOf(threadMessage(100)) + core.thread.filter { it.id != 550L }
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            assertEquals(CONVERSATION_READ_CAP, vm.messages.value?.size)
            assertEquals("nothing arrived", atOpen, vm.expanded.value)

            // A reply arrives; the read drops 100 again to stay at 500.
            core.thread = core.thread.drop(1) + threadMessage(601).copy(isSeen = false)
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            assertEquals(atOpen + 601L, vm.expanded.value)
        }

    /**
     * #2905 review: the core keeps a conversation's newest by when each arrived, not by the date the list is in.
     * The shown 500 are dated 2099 and seen; a reply dated tomorrow arrives last and sorts first by date: it is
     * expanded. A message that leaves lets in one that arrived before all the others, dated later than them all:
     * it sorts last, but didn't arrive, so it stays collapsed.
     */
    @Test
    fun aReadAtTheCapGoesByArrivalNotByDate() =
        runTest {
            val y2099 = 4_070_908_800L
            val now = 1_800_000_000L

            fun flood(id: Long) = threadMessage(id).copy(date = y2099 + id, arrival = now + id)

            // 99, read, dated after everything but which arrived before it all: the core leaves it out (#2931).
            val refill = threadMessage(99).copy(date = y2099 + 10_000, arrival = now - 1)
            val core = FakeThreadCore()
            core.thread = (101L..600L).map(::flood)
            core.leftOutOfRead = listOf(refill)
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            val atOpen = vm.expanded.value

            // A reply dated tomorrow, which arrived last: by date it is first, and 101, the first to arrive, leaves.
            val reply = threadMessage(601).copy(date = now + 86_400, arrival = now + 1_000, isSeen = false)
            core.thread = listOf(reply) + core.thread.filter { it.id != 101L }
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            assertEquals(CONVERSATION_READ_CAP, vm.messages.value?.size)
            assertEquals("the reply arrived", atOpen + 601L, vm.expanded.value)

            // 300 is deleted; the read takes in 99, and leaves nothing out.
            core.thread = core.thread.filter { it.id != 300L } + refill
            core.leftOutOfRead = emptyList()
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            val listed = vm.messages.value.orEmpty()
            assertEquals(99L, listed.last().id)
            assertEquals("99 didn't arrive", atOpen + 601L, vm.expanded.value)
        }

    /**
     * #2905 self-review: each read after the first asks the core to keep what the screen shows, so an older unread
     * message read at the cap doesn't leave it.
     */
    @Test
    fun aReadKeepsWhatTheScreenShows() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            val listed = vm.messages.value.orEmpty()
            val shown = listed.map { it.id }.toSet()
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            assertEquals(listOf(emptyList<Long>()), core.keepsAsked.take(1))
            assertEquals(shown, core.keepsAsked[1].toSet())

            // A card that followed its message to a copy after a move keeps the copy, not yet listed.
            vm.followed(5, 99, ARCHIVE)
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            assertTrue(99L in core.keepsAsked.last())
        }

    /**
     * #2905 self-review: an unread message from before the floor that the last read, not full, didn't hold came back
     * (another client moved it back, keeping its arrival time): it arrived, and is expanded.
     */
    @Test
    fun anUnreadOneMovedBackAtTheCapArrives() =
        runTest {
            val core = FakeThreadCore()
            core.thread = (101L..600L).map { threadMessage(it).copy(arrival = it) }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            val atOpen = vm.expanded.value

            core.thread = listOf(threadMessage(50).copy(arrival = 50, isSeen = false)) + core.thread
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            assertEquals(atOpen + 50L, vm.expanded.value)
        }

    /** #2931: after a key is by arrival, then by id, as the core orders a conversation's newest. */
    @Test
    fun arrivedAfterGoesByArrivalThenId() {
        val key = ArrivalKey(arrival = 50, id = 7)
        assertTrue(arrivedAfter(threadMessage(1).copy(arrival = 51), key))
        assertTrue(arrivedAfter(threadMessage(8).copy(arrival = 50), key))
        assertFalse(arrivedAfter(threadMessage(7).copy(arrival = 50), key))
        assertFalse(arrivedAfter(threadMessage(9).copy(arrival = 49), key))
    }

    /** A conversation of [shown] newest messages and [leftOut] older ones the core leaves out, by arrival. */
    private fun flooded(
        shown: Int,
        leftOut: Int,
        unread: (Long) -> Boolean = { false },
    ): FakeThreadCore {
        fun one(id: Long) = threadMessage(id).copy(arrival = id, isSeen = !unread(id))
        return FakeThreadCore().apply {
            leftOutOfRead = (1L..leftOut.toLong()).map(::one)
            thread = (leftOut + 1L..(leftOut + shown).toLong()).map(::one)
        }
    }

    /** #2935: a conversation of exactly 500 leaves nothing out: no row, and nothing to page. */
    @Test
    fun exactly500LeaveNothingOut() =
        runTest {
            val core = flooded(shown = 500, leftOut = 0)
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            assertEquals(OlderMessages(), vm.older.value)
            vm.loadOlder()
            assertTrue(core.pagesAsked.isEmpty())
        }

    /** #2935, #2931: 501 leave one out; a page brings it in first, from where the newest 500 end. */
    @Test
    fun the501stIsPagedIn() =
        runTest {
            val core = flooded(shown = 500, leftOut = 1)
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            assertEquals(1, vm.older.value.leftOut)
            val shown = (2L..501L).toList()
            assertEquals(shown, vm.messages.value?.map { it.id })
            vm.loadOlder()
            assertEquals(ArrivalKey(2, 2) to shown, core.pagesAsked.single())
            assertEquals((1L..501L).toList(), vm.messages.value?.map { it.id })
            assertEquals(OlderMessages(leftOut = 0, pages = 1), vm.older.value)
        }

    /**
     * #2931: 1,200 page in as 250, 250 and 200, oldest first, each page leaving out what is shown; a later read
     * keeps them all, and a reopen starts at the newest 500 again.
     */
    @Test
    fun pagesOf1200AreKeptUntilTheConversationCloses() =
        runTest {
            val core = flooded(shown = 500, leftOut = 700)
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            assertEquals(700, vm.older.value.leftOut)
            for ((size, left) in listOf(750 to 450, 1_000 to 200, 1_200 to 0)) {
                vm.loadOlder()
                assertEquals(size, vm.messages.value?.size)
                assertEquals(left, vm.older.value.leftOut)
            }
            assertEquals((1L..1_200L).toList(), vm.messages.value?.map { it.id })
            assertEquals(3, core.pagesAsked.size)
            assertEquals(ArrivalKey(451, 451), core.pagesAsked[1].first)

            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            assertEquals(1_200, vm.messages.value?.size)
            assertEquals(0, vm.older.value.leftOut)

            vm.close()
            vm.shown()
            assertEquals(500, vm.messages.value?.size)
            assertEquals(OlderMessages(leftOut = 700), vm.older.value)
        }

    /**
     * #2923: an unread message the first read left out (past its 250 older unread ones) comes in with a page,
     * expanded as unread ones are at open; a later read doesn't count it as arrived.
     */
    @Test
    fun anOldUnreadOnePagedInIsExpanded() =
        runTest {
            val core = flooded(shown = 500, leftOut = 300, unread = { it == 10L })
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.loadOlder()
            assertFalse(10L in vm.expanded.value)
            vm.loadOlder()
            assertTrue(10L in vm.expanded.value)
            val expanded = vm.expanded.value
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            assertEquals(expanded, vm.expanded.value)
        }

    /**
     * #2931 self-review: a read that finishes while a page is on its way isn't undone by the page: a message that
     * left meanwhile stays gone, and one that arrived stays.
     */
    @Test
    fun aReadDuringAPageIsKept() =
        runTest {
            val core = flooded(shown = 500, leftOut = 10)
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            val gate = kotlinx.coroutines.CompletableDeferred<Unit>()
            core.pageGate = gate
            vm.loadOlder()
            core.thread = core.thread.filter { it.id != 300L } + threadMessage(601).copy(arrival = 601)
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            gate.complete(Unit)
            val ids =
                vm.messages.value
                    .orEmpty()
                    .map { it.id }
            assertFalse(300L in ids)
            assertTrue(601L in ids)
            assertEquals((1L..10L).toList(), ids.take(10))
            assertEquals(510, ids.size)
            assertEquals(0, vm.older.value.leftOut)
        }

    /** #2931: 20 pages, then no more: the row says how many are left. */
    @Test
    fun pagingStopsAfter20Pages() =
        runTest {
            val core = flooded(shown = 500, leftOut = CONVERSATION_MAX_PAGES * OLDER_PAGE + 100)
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            repeat(CONVERSATION_MAX_PAGES + 1) { vm.loadOlder() }
            assertEquals(CONVERSATION_MAX_PAGES, core.pagesAsked.size)
            assertEquals(OlderMessages(leftOut = 100, pages = CONVERSATION_MAX_PAGES), vm.older.value)
        }

    /**
     * #3115 review: a reopen whose reread fails puts back the last visit's pages with their count, so the cap
     * still holds: no 21st page once the next read works.
     */
    @Test
    fun aFailedRereadPutsThePagesBackWithTheirCount() =
        runTest {
            val core = flooded(shown = 500, leftOut = CONVERSATION_MAX_PAGES * OLDER_PAGE + 100)
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            repeat(CONVERSATION_MAX_PAGES) { vm.loadOlder() }
            val shown = vm.messages.value
            vm.close()
            core.readFailure = SyncFailure.Failed(SyncErrorKind.BUSY)
            vm.shown()
            assertEquals(shown, vm.messages.value)
            assertEquals(OlderMessages(leftOut = 100, pages = CONVERSATION_MAX_PAGES), vm.older.value)
            core.readFailure = null
            vm.retryLoad()
            vm.loadOlder()
            assertEquals(CONVERSATION_MAX_PAGES, core.pagesAsked.size)
            assertEquals(OlderMessages(leftOut = 100, pages = CONVERSATION_MAX_PAGES), vm.older.value)
            assertEquals(500 + CONVERSATION_MAX_PAGES * OLDER_PAGE, vm.messages.value?.size)
        }

    /** #2931: a page that fails says so, keeps what is shown, and a tap tries again. */
    @Test
    fun aFailedPageCanBeTriedAgain() =
        runTest {
            val core = flooded(shown = 500, leftOut = 10)
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            core.pageFailure = SyncFailure.Failed(SyncErrorKind.BUSY)
            vm.loadOlder()
            assertEquals(OlderMessages(leftOut = 10, failed = true), vm.older.value)
            assertEquals(500, vm.messages.value?.size)
            core.pageFailure = null
            vm.loadOlder()
            assertEquals(OlderMessages(leftOut = 0, pages = 1), vm.older.value)
            assertEquals(510, vm.messages.value?.size)
        }

    /**
     * #2905 review: with 750 shown, a followed copy and an expanded card still come within the core's first 750,
     * and an expanded id no longer shown takes no shown one's place.
     */
    @Test
    fun theKeepListPutsFollowedAndExpandedFirst() {
        val cap = CONVERSATION_READ_CAP + CONVERSATION_OLDER_UNREAD
        val shown = (1L..cap.toLong()).toList()
        val keep = conversationKeep(shown, followed = listOf(9_000L), expanded = setOf(700L, 8_000L))
        assertEquals(listOf(9_000L, 700L), keep.take(2))
        assertFalse(8_000L in keep)
        assertEquals(cap + 1, keep.size)
        assertEquals(setOf(9_000L) + shown, keep.toSet())
        // What the core keeps: the first 750.
        assertTrue(keep.take(cap).containsAll(listOf(9_000L, 700L)))
        // A followed copy that is also shown and expanded comes once.
        assertEquals(listOf(5L, 1L, 2L), conversationKeep(listOf(1L, 2L, 5L), listOf(5L), setOf(5L)))
    }

    /**
     * #2905 self-review: a read that drops the original's row before listing the copy its card followed still asks
     * to keep the copy, first, until a read lists it.
     */
    @Test
    fun aFollowedCopyIsKeptFirstUntilAReadListsIt() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.toggle(1)
            vm.followed(1, 9, INBOX)
            // The original left; the copy hasn't synced yet.
            core.thread = listOf(threadMessage(2))
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            assertEquals(9L, core.keepsAsked.last().first())
            // Listed now: kept as a shown one from then on.
            core.thread = listOf(threadMessage(9), threadMessage(2))
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            assertTrue(9L in core.keepsAsked.last())
            core.thread = listOf(threadMessage(2))
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            assertFalse(9L in core.keepsAsked.last())
        }

    @Test
    fun aRevealedFoldAndACollapsedMessageStayRevealed() =
        runTest {
            val vm = ConversationViewModel(FakeThreadCore(), FakeAppSettings(), THREAD, TestUndoClock())
            vm.revealFold(listOf(2L, 3L))
            vm.revealFold(listOf(2L, 3L))
            assertEquals(setOf(2L, 3L), vm.revealedFolds.value)
            // Collapsing a message keeps its row: it never folds away under the user's finger.
            vm.toggle(5)
            assertEquals(setOf(2L, 3L), vm.revealedFolds.value)
            vm.toggle(5)
            assertEquals(setOf(2L, 3L, 5L), vm.revealedFolds.value)
        }

    /** #1383: a card that followed its message to the copy after a move keeps the copy expanded. */
    @Test
    fun aFollowedCopyStaysExpandedWhenTheNextReadListsIt() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.toggle(1)
            vm.followed(1, 9, INBOX)
            core.thread = listOf(threadMessage(9), threadMessage(2))
            core.events.tryEmit(CoreEvent.MessagesChanged(INBOX))
            assertTrue(9L in vm.expanded.value)
        }

    /** #1383 self-review: a second tap on Delete while the first is still running deletes once. */
    @Test
    fun aDoubleTappedDeleteRunsOnce() =
        runTest {
            val gate = kotlinx.coroutines.CompletableDeferred<Unit>()
            val core = FakeThreadCore().apply { swipeGate = gate }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.deleteInline(threadMessage(2))
            vm.deleteInline(threadMessage(2))
            vm.archiveInline(threadMessage(1))
            vm.archiveInline(threadMessage(1))
            gate.complete(Unit)
            assertEquals(
                listOf(Triple(2L, MessageAction.Delete, true), Triple(1L, MessageAction.Archive, true)),
                core.swiped,
            )
            // Done: a later tap (after an Undo brought it back) acts again.
            vm.deleteInline(threadMessage(2))
            assertEquals(3, core.swiped.size)
        }

    /** #1383 self-review (#1088): closed while the core is asked, the question never shows at a later open. */
    @Test
    fun aDeleteForGoodQuestionDoesNotOutliveTheScreen() =
        runTest {
            val gate = kotlinx.coroutines.CompletableDeferred<Unit>()
            val core =
                FakeThreadCore().apply {
                    deletedForGood = 1
                    countGate = gate
                }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.deleteInline(threadMessage(2))
            vm.close()
            gate.complete(Unit)
            assertNull(vm.confirmForGood.value)
            assertTrue(core.swiped.isEmpty())
        }

    /**
     * #2009: a card rotated drops its decrypted files and a waiting "Open this file?" (keeping the message open), as
     * the reader does; scrolled away, it closes the message too and is off.
     */
    @Test
    fun aRotatedCardDropsItsDecryptedFiles() {
        fun left(leaving: Boolean): List<String> {
            val calls = mutableListOf<String>()
            cardLeft(
                leaving = leaving,
                hidden = { calls += "hidden(forGood=$it)" },
                closeFiles = { calls += "closeFiles(keepOpened=$it)" },
                cardOff = { calls += "cardOff" },
            )
            return calls
        }
        assertEquals(listOf("hidden(forGood=false)", "closeFiles(keepOpened=true)"), left(leaving = false))
        assertEquals(
            listOf("hidden(forGood=true)", "closeFiles(keepOpened=false)", "cardOff"),
            left(leaving = true),
        )
    }

    /** #2006: closed and opened again while the core is asked, the question doesn't pop up on the new open. */
    @Test
    fun aDeleteForGoodQuestionDoesNotReachAReopenedScreen() =
        runTest {
            val gate = kotlinx.coroutines.CompletableDeferred<Unit>()
            val core =
                FakeThreadCore().apply {
                    deletedForGood = 1
                    countGate = gate
                }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.deleteInline(threadMessage(2))
            vm.close()
            vm.shown()
            gate.complete(Unit)
            assertNull(vm.confirmForGood.value)
            assertTrue(core.swiped.isEmpty())
            // Nothing held: the reopened screen can swipe it again.
            vm.deleteInline(threadMessage(2))
            assertEquals(threadMessage(2), vm.confirmForGood.value)
        }

    /** #1383 self-review (#1088): a message a sync moved out of Trash while asked is deleted with Undo. */
    @Test
    fun aConfirmAsksAgainAndOffersUndoWhenNoLongerForGood() =
        runTest {
            val core = FakeThreadCore().apply { deletedForGood = 1 }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.deleteInline(threadMessage(2))
            core.deletedForGood = 0
            vm.confirmDeleteForGood()
            assertEquals(listOf(Triple(2L, MessageAction.Delete, true)), core.swiped)
            assertEquals(UndoOffer(2, SwipeAction.DELETE, 0), vm.undo.value.offer)
        }

    /** #1383 (rule 72): a Delete of a message in Trash is for good, so it asks first, swiped or from its card. */
    @Test
    fun aDeleteOfAMessageInTrashAsksFirstAndRunsOnlyOnConfirm() =
        runTest {
            val core = FakeThreadCore().apply { deletedForGood = 1 }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.swipe(threadMessage(2), SwipeAction.DELETE)
            assertEquals(2L, vm.confirmForGood.value?.id)
            assertTrue("nothing deleted before the answer", core.swiped.isEmpty())
            vm.cancelDeleteForGood()
            assertNull(vm.confirmForGood.value)
            assertTrue("a No deletes nothing", core.swiped.isEmpty())

            vm.deleteInline(threadMessage(2))
            vm.confirmDeleteForGood()
            assertEquals(listOf(Triple(2L, MessageAction.Delete, false)), core.swiped)
            assertNull("no Undo for a delete for good", vm.undo.value.offer)
            assertEquals(0, vm.undo.value.inFlight)
        }

    @Test
    fun inlineArchiveAndDeleteOfferTheConversationsUndo() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.archiveInline(threadMessage(1))
            assertEquals(UndoOffer(1, SwipeAction.ARCHIVE, 0), vm.undo.value.offer)
            vm.deleteInline(threadMessage(2))
            assertEquals(UndoOffer(2, SwipeAction.DELETE, 0), vm.undo.value.offer)
            assertEquals(
                listOf(Triple(1L, MessageAction.Archive, true), Triple(2L, MessageAction.Delete, true)),
                core.swiped,
            )
            vm.moveInline(threadMessage(2))
            assertEquals(
                listOf(ARCHIVE, PROJECTS),
                vm.moveTargets.value!!
                    .second
                    .map { it.id },
            )
        }

    /**
     * #1383 review (2): a conversation opened again opens as on the first time, with the newest and every unread
     * message expanded, although its view model is kept: one collapsed last time, or marked unread since, expands.
     */
    @Test
    fun aReopenedConversationExpandsTheNewestAndTheUnreadAgain() =
        runTest {
            val core =
                FakeThreadCore().apply {
                    thread = listOf(threadMessage(1), threadMessage(2).copy(isSeen = false), threadMessage(3))
                }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.shown()
            vm.toggle(2)
            vm.toggle(3)
            vm.revealFold(listOf(1L))
            vm.close()

            // Message 1 was marked unread from the list meanwhile.
            core.thread = listOf(threadMessage(1).copy(isSeen = false), threadMessage(2), threadMessage(3))
            vm.shown()
            assertEquals(setOf(1L, 3L), vm.expanded.value)
            assertTrue("no fold the last visit opened", vm.revealedFolds.value.isEmpty())
        }

    /**
     * #1383 review (2): back from a message opened over it (not closed), a conversation keeps what the user
     * expanded and collapsed.
     */
    @Test
    fun aConversationShownAgainWithoutClosingKeepsItsExpandedMessages() =
        runTest {
            val vm = ConversationViewModel(FakeThreadCore(), FakeAppSettings(), THREAD, TestUndoClock())
            vm.shown()
            vm.toggle(1)
            vm.toggle(2)
            vm.shown()
            assertEquals(setOf(1L), vm.expanded.value)
        }

    /**
     * #1383 review (7): while a confirmed Delete for good runs, another Delete of the same message neither asks
     * again nor deletes it a second time.
     */
    @Test
    fun aDeleteDuringAConfirmedDeleteForGoodIsNotAskedAgain() =
        runTest {
            val gate = kotlinx.coroutines.CompletableDeferred<Unit>()
            val core = FakeThreadCore().apply { deletedForGood = 1 }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.deleteInline(threadMessage(2))
            core.swipeGate = gate
            vm.confirmDeleteForGood()
            vm.deleteInline(threadMessage(2))
            assertNull("not asked again", vm.confirmForGood.value)
            gate.complete(Unit)
            assertEquals(listOf(Triple(2L, MessageAction.Delete, false)), core.swiped)
        }

    /**
     * #1383 review (3): a message in Trash swiped to Delete keeps its row away from the start of the check, through
     * the question and the confirmed delete, and for the usual wait after it while the next read drops it.
     */
    @Test
    fun aDeleteForGoodHoldsItsRowUntilTheDeleteHasLanded() =
        runTest {
            val countGate = kotlinx.coroutines.CompletableDeferred<Unit>()
            val swipeGate = kotlinx.coroutines.CompletableDeferred<Unit>()
            val core = FakeThreadCore().apply { deletedForGood = 1 }
            core.countGate = countGate
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.swipe(threadMessage(2), SwipeAction.DELETE)
            assertEquals("held while the core is asked", setOf(2L), vm.held.value)
            countGate.complete(Unit)
            assertEquals(setOf(2L), vm.held.value)
            core.swipeGate = swipeGate
            vm.confirmDeleteForGood()
            assertEquals("held while the confirmed delete runs", setOf(2L), vm.held.value)
            swipeGate.complete(Unit)
            assertEquals("held while the next read drops it", setOf(2L), vm.held.value)
            testScheduler.advanceTimeBy(app.mailcrane.ui.messagelist.SWIPE_REMOVE_TIMEOUT_MS + 1)
            assertTrue(vm.held.value.isEmpty())
        }

    /** #1383 review (3): a No, or a refused delete, lets the row come back at once. */
    @Test
    fun aNoOrARefusalLetsTheRowBackAtOnce() =
        runTest {
            val core = FakeThreadCore().apply { deletedForGood = 1 }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.swipe(threadMessage(2), SwipeAction.DELETE)
            vm.cancelDeleteForGood()
            assertTrue(vm.held.value.isEmpty())

            core.deletedForGood = 0
            core.actionFailure = ActionFailure.NoArchiveFolder()
            vm.swipe(threadMessage(1), SwipeAction.ARCHIVE)
            assertTrue("refused: back at once", vm.held.value.isEmpty())
        }

    /**
     * #1383 review (8): a Delete swipe while that message's Delete is already running starts nothing, and its row
     * is held by the running one, rather than hanging on nothing until the timeout.
     */
    @Test
    fun aSwipeOnAMessageAlreadyLeavingIsHeldByTheRunningAction() =
        runTest {
            val gate = kotlinx.coroutines.CompletableDeferred<Unit>()
            val core = FakeThreadCore().apply { swipeGate = gate }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.deleteInline(threadMessage(2))
            vm.swipe(threadMessage(2), SwipeAction.DELETE)
            assertEquals(setOf(2L), vm.held.value)
            gate.complete(Unit)
            assertEquals("deleted once", listOf(Triple(2L, MessageAction.Delete, true)), core.swiped)
        }

    /** #1383 review (4): once a card followed its message to the copy, a swipe on its row acts on the copy. */
    @Test
    fun aSwipeAfterAFollowActsOnTheCopy() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.followed(2, 9, PROJECTS)
            vm.swipe(threadMessage(2), SwipeAction.ARCHIVE)
            assertEquals(listOf(Triple(9L, MessageAction.Archive, true)), core.swiped)
            assertTrue("the swiped row stays away", 2L in vm.held.value)
            vm.swipe(threadMessage(2), SwipeAction.MOVE)
            assertEquals(
                "the copy's own folder is the one left out",
                listOf(INBOX, ARCHIVE),
                vm.moveTargets.value!!
                    .second
                    .map { it.id },
            )
            assertEquals(9L, vm.moveTargets.value!!.first)
        }

    /** #1383 self-review: a second "Delete for good?" replaces the first, which counts as a No and lets its row go. */
    @Test
    fun aSecondDeleteForGoodQuestionLetsTheFirstGo() =
        runTest {
            val core = FakeThreadCore().apply { deletedForGood = 1 }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.deleteInline(threadMessage(1))
            vm.deleteInline(threadMessage(2))
            assertEquals(2L, vm.confirmForGood.value?.id)
            assertEquals(setOf(2L), vm.held.value)
            vm.cancelDeleteForGood()
            vm.deleteInline(threadMessage(1))
            assertEquals("the first can be deleted again", 1L, vm.confirmForGood.value?.id)
        }

    /**
     * #1612 review: a message archived and then deleted while its row waits to drop keeps its row away while the
     * delete runs: the archive's wait ending lets go of its own hold only.
     */
    @Test
    fun anArchivesWaitNeverLetsGoOfALaterActionsHold() =
        runTest {
            val core = FakeThreadCore()
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.archiveInline(threadMessage(2))
            assertEquals("archived, its row waits to drop", setOf(2L), vm.held.value)
            val gate = kotlinx.coroutines.CompletableDeferred<Unit>()
            core.swipeGate = gate
            vm.deleteInline(threadMessage(2))
            testScheduler.advanceTimeBy(app.mailcrane.ui.messagelist.SWIPE_REMOVE_TIMEOUT_MS + 1)
            assertEquals("held by the delete still running", setOf(2L), vm.held.value)
            gate.complete(Unit)
            testScheduler.advanceTimeBy(app.mailcrane.ui.messagelist.SWIPE_REMOVE_TIMEOUT_MS + 1)
            assertTrue(vm.held.value.isEmpty())
        }

    /**
     * #1612 review: an action whose core call is cancelled (or throws what the app doesn't know) still ends: its row
     * comes back, nothing counts as waiting for the core, and the message can be acted on again.
     */
    @Test
    fun aCancelledActionLetsItsRowBackAndCanRunAgain() =
        runTest {
            val core = FakeThreadCore().apply { swipeThrows = kotlinx.coroutines.CancellationException("gone") }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.deleteInline(threadMessage(2))
            assertTrue("its row is back", vm.held.value.isEmpty())
            assertEquals("nothing waits for the core", 0, vm.undo.value.inFlight)
            core.swipeThrows = null
            vm.deleteInline(threadMessage(2))
            assertEquals("deleted on the next try", listOf(Triple(2L, MessageAction.Delete, true)), core.swiped)
        }

    /** #1383 self-review: an Archive swipe while the card's Delete runs starts nothing. */
    @Test
    fun anArchiveSwipeWhileADeleteRunsStartsNothing() =
        runTest {
            val gate = kotlinx.coroutines.CompletableDeferred<Unit>()
            val core = FakeThreadCore().apply { swipeGate = gate }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.deleteInline(threadMessage(2))
            vm.swipe(threadMessage(2), SwipeAction.ARCHIVE)
            gate.complete(Unit)
            assertEquals(listOf(Triple(2L, MessageAction.Delete, true)), core.swiped)
        }

    /** #1383 review (1): a card reads again when it comes back after leaving, never after a rotation. */
    @Test
    fun aCardReadsAgainOnlyWhenBackAfterLeaving() =
        runTest {
            val vm = ConversationViewModel(FakeThreadCore(), FakeAppSettings(), THREAD, TestUndoClock())
            assertTrue("first shown", vm.cardOn(2))
            assertFalse("a rotation: still on", vm.cardOn(2))
            vm.cardOff(2)
            assertTrue("back after leaving", vm.cardOn(2))
        }

    /** #1869: a card not composed again after a rotation counts as back later; one that was composed is kept. */
    @Test
    fun aCardLeftOffAfterARotationIsBackLater() =
        runTest {
            val vm = ConversationViewModel(FakeThreadCore(), FakeAppSettings(), THREAD, TestUndoClock())
            assertTrue(vm.cardOn(1))
            assertTrue(vm.cardOn(2))
            vm.cardsRotated()
            assertFalse("composed again straight after the rotation: kept, no reread", vm.cardOn(1))
            vm.rotationSettled()
            assertTrue("not composed after the rotation, so back", vm.cardOn(2))
            assertFalse("still on screen", vm.cardOn(1))
        }

    /** #1869: two rotations before any scroll keep the cards of the first one that the second one didn't compose. */
    @Test
    fun twoRotationsInARowKeepWhatWasOnBeforeBoth() =
        runTest {
            val vm = ConversationViewModel(FakeThreadCore(), FakeAppSettings(), THREAD, TestUndoClock())
            vm.cardOn(1)
            vm.cardOn(2)
            vm.cardsRotated()
            assertFalse(vm.cardOn(1))
            vm.cardsRotated()
            assertFalse("first rotation's card 2, still before the first frame", vm.cardOn(2))
            assertFalse(vm.cardOn(1))
            vm.rotationSettled()
        }

    /** #1869: a card collapsed while rotated is off for good, so expanded again it is back. */
    @Test
    fun aCardCollapsedAfterARotationIsBackWhenExpanded() =
        runTest {
            val vm = ConversationViewModel(FakeThreadCore(), FakeAppSettings(), THREAD, TestUndoClock())
            vm.cardOn(2)
            vm.cardsRotated()
            assertFalse(vm.cardOn(2))
            vm.rotationSettled()
            vm.cardOff(2)
            assertTrue(vm.cardOn(2))
        }

    /** #1869 self-review: a card collapsed before the new composition settles is back when expanded again. */
    @Test
    fun aCardCollapsedBeforeTheRotationSettlesIsBackWhenExpanded() =
        runTest {
            val vm = ConversationViewModel(FakeThreadCore(), FakeAppSettings(), THREAD, TestUndoClock())
            vm.cardOn(2)
            vm.cardsRotated()
            vm.cardOff(2)
            assertTrue(vm.cardOn(2))
        }

    /** #3234 review: a card torn down for a rotation leaves for good once the new composition is up without it. */
    @Test
    fun onlyACardNotPutUpAgainLeavesForGood() =
        runTest {
            val vm = ConversationViewModel(FakeThreadCore(), FakeAppSettings(), THREAD, TestUndoClock())
            val left = mutableListOf<Pair<Long, Set<Long>>>()
            for (id in 1L..3L) {
                vm.cardOn(id)
                vm.cardKept(id) { open -> left += id to open }
            }
            vm.cardsRotated()
            vm.cardOn(1)
            vm.cardOff(2)
            assertEquals("not before the first frame", emptyList<Pair<Long, Set<Long>>>(), left)
            vm.rotationSettled(open = setOf(9L))
            vm.rotationSettled()
            assertEquals("once, and only the card neither put up again nor already gone", listOf(3L to setOf(9L)), left)
        }

    /** #1869: a close empties the bookkeeping, as on any close. */
    @Test
    fun aCloseWhileRotatedForgetsTheCards() =
        runTest {
            val vm = ConversationViewModel(FakeThreadCore(), FakeAppSettings(), THREAD, TestUndoClock())
            vm.cardOn(2)
            vm.cardsRotated()
            vm.close()
            assertTrue(vm.cardOn(2))
        }

    /** #2150: a conversation held only in Trash, opened from its Trash row, shows the Trash messages. */
    @Test
    fun aTrashConversationShowsItsTrashMessages() =
        runTest {
            val inTrash = (1L..3L).map { threadMessage(it, TRASH) }
            val core =
                FakeThreadCore().apply {
                    thread = emptyList()
                    inFolder = mapOf(TRASH to inTrash)
                }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock(), originFolderId = TRASH)
            assertEquals(inTrash, vm.messages.value)
            core.events.tryEmit(CoreEvent.MessagesChanged(TRASH))
            assertEquals("each read asks for Trash", listOf<Long?>(TRASH, TRASH), core.originsAsked)
        }

    /** #2150: the same for Spam. */
    @Test
    fun aSpamConversationShowsItsSpamMessages() =
        runTest {
            val inSpam = (1L..3L).map { threadMessage(it, SPAM) }
            val core =
                FakeThreadCore().apply {
                    thread = emptyList()
                    inFolder = mapOf(SPAM to inSpam)
                }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock(), originFolderId = SPAM)
            assertEquals(inSpam, vm.messages.value)
        }

    /** #2150: with no origin (the Unified Inbox, search) the conversation reads as before. */
    @Test
    fun aConversationWithNoOriginReadsAcrossFolders() =
        runTest {
            val core = FakeThreadCore().apply { inFolder = mapOf(TRASH to listOf(threadMessage(9, TRASH))) }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            assertEquals(listOf(threadMessage(1), threadMessage(2)), vm.messages.value)
            assertEquals(listOf<Long?>(null), core.originsAsked)
        }

    /** #2150 criterion 5: deleting the last message of a Trash conversation still empties it, and Undo is offered. */
    @Test
    fun deletingTheLastTrashMessageEmptiesTheConversation() =
        runTest {
            val core =
                FakeThreadCore().apply {
                    thread = emptyList()
                    inFolder = mapOf(TRASH to listOf(threadMessage(4, TRASH)))
                    deleteRemoves = true
                }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock(), originFolderId = TRASH)
            assertEquals(listOf(threadMessage(4, TRASH)), vm.messages.value)
            vm.swipe(threadMessage(4, TRASH), SwipeAction.DELETE)
            assertEquals(emptyList<MessageSummary>(), vm.messages.value)
            assertEquals(UndoOffer(4, SwipeAction.DELETE, 0), vm.undo.value.offer)
        }

    /** A save-as document that records what was copied into it and whether it was removed (#1871 review). */
    private class RecordingTarget(
        private val copies: Boolean = true,
    ) : app.mailcrane.ui.message.SaveTarget {
        val copied = mutableListOf<java.io.File>()
        var removed = false

        override suspend fun copy(file: java.io.File): Boolean {
            copied += file
            return copies
        }

        override suspend fun remove() {
            removed = true
        }
    }

    /** A conversation whose core writes part "2" of message 4, as the real one does, and nothing else. */
    private fun savingCore(): MailboxCore =
        object : MailboxCore by FakeThreadCore() {
            override suspend fun saveAttachment(
                messageId: Long,
                partId: String,
                destDir: String,
            ): String {
                if (messageId != 4L || partId != "2") {
                    throw app.mailcrane.core.AttachmentFailure
                        .NotFound()
                }
                return java.io
                    .File(destDir, "a.pdf")
                    .apply { writeText("part") }
                    .path
            }
        }

    private fun attachment(partId: String) =
        app.mailcrane.core.AttachmentInfo(name = "a.pdf", mimeType = "application/pdf", size = 4u, partId = partId)

    private fun tempDir() =
        kotlin.io.path
            .createTempDirectory("save")
            .toFile()
            .also { it.deleteOnExit() }

    /** A composed card's Save as that records the parts [handed] to it, and their documents in [targets]. */
    private fun savingCard(
        handed: MutableList<String>,
        targets: MutableList<app.mailcrane.ui.message.SaveTarget> = mutableListOf(),
    ): CardSave =
        { a, target ->
            handed += a.partId
            targets += target
        }

    /** #1871 review: a composed card gets the result, so its view model saves it (and asks for the lock there). */
    @Test
    fun aSaveAsResultGoesToItsComposedCard() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            val handed = mutableListOf<Pair<String, app.mailcrane.ui.message.SaveTarget>>()
            val card: CardSave = { a, t ->
                handed += a.partId to t
            }
            vm.cardSavers.register(4, card)
            val target = RecordingTarget()
            vm.saveAttachment(4, attachment("2"), tempDir(), target)
            assertEquals(listOf("2"), handed.map { it.first })
            assertFalse(target.removed)
            assertTrue(target.copied.isEmpty())
            val written = java.io.File("a.pdf")
            assertTrue(handed.single().second.copy(written))
            assertEquals("the picked document", listOf(written), target.copied)
        }

    /** #1871 review: with its card not composed (collapsed after a restore), a plain part is still saved. */
    @Test
    fun aPlainPartSavesWithNoCard() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            val target = RecordingTarget()
            vm.saveAttachment(4, attachment("2"), tempDir(), target)
            assertEquals(listOf("part"), target.copied.map { it.readText() })
            assertFalse(target.removed)
            assertEquals(R.string.attachment_saved, vm.notices.first())
        }

    /** #1871 review: a part the core can't write says so, and the empty document goes (#2764). */
    @Test
    fun aPartTheCoreCantWriteSaysSoAndRemovesTheDocument() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            val target = RecordingTarget()
            vm.saveAttachment(4, attachment("9"), tempDir(), target)
            assertTrue(target.copied.isEmpty())
            assertTrue(target.removed)
            assertEquals(R.string.attachment_cant_save, vm.notices.first())
        }

    /** A copy that fails says so and removes the document, as the card does. */
    @Test
    fun aFailedCopySaysSoAndRemovesTheDocument() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            val target = RecordingTarget(copies = false)
            vm.saveAttachment(4, attachment("2"), tempDir(), target)
            assertTrue(target.removed)
            assertEquals(R.string.attachment_cant_save, vm.notices.first())
        }

    /** #2969 review: a copy that works after the conversation is gone keeps its file. */
    @Test
    fun aCopyThatFinishesAfterTheConversationIsGoneKeepsItsFile() =
        runTest {
            val ended = CompletableDeferred<Boolean>()
            var deleted = false
            val target =
                app.mailcrane.ui.message.DocumentTarget(
                    copier = { ended.await() },
                    isEmpty = { true },
                    delete = { deleted = true },
                )
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            vm.saveAttachment(4, attachment("2"), tempDir(), target)
            vm.viewModelScope.cancel()
            ended.complete(true)
            assertFalse(deleted)
        }

    /** #1871 review: a decrypted part waits for its card, and goes to it once the card is composed again. */
    @Test
    fun aDecryptedPartWaitsForItsCard() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            val target = RecordingTarget()
            vm.saveAttachment(4, attachment("pgp/1"), tempDir(), target)
            assertFalse(target.removed)
            val handed = mutableListOf<String>()
            vm.cardSavers.register(4, savingCard(handed))
            assertEquals(listOf("pgp/1"), handed)
            assertFalse(target.removed)
        }

    /** #1871 review: a decrypted part whose card never comes back says it can't save, never silence. */
    @Test
    fun aDecryptedPartWithNoCardSaysItCantSave() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            val target = RecordingTarget()
            vm.saveAttachment(4, attachment("pgp/1"), tempDir(), target, waitMs = 0)
            assertTrue(target.copied.isEmpty())
            assertTrue(target.removed)
            assertEquals(R.string.attachment_cant_save, vm.notices.first())
        }

    /** #1871 self-review, #2959: a message moved while the picker was open saves from the copy its card followed. */
    @Test
    fun aSaveAsOfAMovedMessageGoesToTheCopy() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            val handed = mutableListOf<String>()
            vm.cardSavers.register(9, savingCard(handed))
            vm.followed(4, 9, ARCHIVE)
            val target = RecordingTarget()
            vm.saveAttachment(4, attachment("pgp/1"), tempDir(), target, waitMs = 0)
            assertEquals(listOf("pgp/1"), handed)
            assertFalse(target.removed)
        }

    /** #2958: a card that came back collapsed after a process death is expanded and shown, then given the save. */
    @Test
    fun aDecryptedPartBringsItsCollapsedCardBack() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            assertEquals(setOf(2L), vm.expanded.value)
            val target = RecordingTarget()
            vm.saveAttachment(1, attachment("pgp/1.2"), tempDir(), target)
            assertEquals(setOf(1L, 2L), vm.expanded.value)
            assertEquals(1L, vm.cardToShow.value)
            val handed = mutableListOf<String>()
            vm.cardSavers.register(1, savingCard(handed))
            assertEquals(listOf("pgp/1.2"), handed)
            assertFalse(target.removed)
            assertNull("no later jump", vm.cardToShow.value)
            assertEquals("stays open, as at the tap", setOf(1L, 2L), vm.expanded.value)
        }

    /** #2958: a result that arrives before the first read isn't undone by the messages that read expands. */
    @Test
    fun aResultBeforeTheFirstReadStillExpandsItsCard() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            val core = FakeThreadCore().apply { firstReadGate = gate }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.saveAttachment(1, attachment("pgp/1"), tempDir(), RecordingTarget())
            assertNull(vm.cardToShow.value)
            gate.complete(Unit)
            assertEquals(setOf(1L, 2L), vm.expanded.value)
            assertEquals(1L, vm.cardToShow.value)
        }

    /** #2958: a card that never comes ends the wait in time, with nothing left open, shown or on disk. */
    @Test
    fun aCardThatNeverComesBackIsCollapsedAgain() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            val dir = tempDir()
            val target = RecordingTarget()
            vm.saveAttachment(1, attachment("pgp/1"), dir, target)
            testScheduler.advanceTimeBy(CARD_RETURN_WAIT_MS - 1)
            testScheduler.runCurrent()
            assertFalse(target.removed)
            testScheduler.advanceTimeBy(2)
            testScheduler.runCurrent()
            assertTrue(target.removed)
            assertEquals(R.string.attachment_cant_save, vm.notices.first())
            assertEquals(setOf(2L), vm.expanded.value)
            assertNull(vm.cardToShow.value)
            assertEquals(emptyList<java.io.File>(), dir.walk().filter { it.isFile }.toList())
        }

    /** #2958: only what the save expanded is collapsed again, not a card that was open. */
    @Test
    fun anOpenCardStaysOpenWhenTheSaveGivesUp() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            vm.saveAttachment(2, attachment("pgp/1"), tempDir(), RecordingTarget())
            assertEquals("off screen, maybe", 2L, vm.cardToShow.value)
            testScheduler.advanceTimeBy(CARD_RETURN_WAIT_MS + 1)
            testScheduler.runCurrent()
            assertEquals(setOf(2L), vm.expanded.value)
        }

    /** #2958: the second card is shown only once the first has saved, as scrolling the first away drops its save. */
    @Test
    fun twoDecryptedSavesBringTheirCardsBackInTurn() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            vm.saveAttachment(1, attachment("pgp/1"), tempDir(), RecordingTarget())
            vm.saveAttachment(2, attachment("pgp/2"), tempDir(), RecordingTarget())
            assertEquals(1L, vm.cardToShow.value)
            val handed = mutableListOf<String>()
            val targets = mutableListOf<app.mailcrane.ui.message.SaveTarget>()
            vm.cardSavers.register(1, savingCard(handed, targets))
            assertEquals(listOf("pgp/1"), handed)
            assertNull("the first is still saving, or asks for the screen lock", vm.cardToShow.value)
            assertTrue(targets.single().copy(java.io.File("a.pdf")))
            assertEquals(2L, vm.cardToShow.value)
            vm.cardSavers.register(2, savingCard(handed))
            assertEquals(listOf("pgp/1", "pgp/2"), handed)
        }

    /** #2958 review: a card on screen that is saving isn't scrolled away either; its removed document ends it. */
    @Test
    fun aCardOnScreenSavesBeforeAnotherIsBroughtBack() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            val targets = mutableListOf<app.mailcrane.ui.message.SaveTarget>()
            vm.cardSavers.register(2, savingCard(mutableListOf(), targets))
            vm.saveAttachment(2, attachment("pgp/2"), tempDir(), RecordingTarget())
            vm.saveAttachment(1, attachment("pgp/1"), tempDir(), RecordingTarget())
            assertNull(vm.cardToShow.value)
            targets.single().remove()
            assertEquals(1L, vm.cardToShow.value)
        }

    /** #2958 review: the next one waits a while only, then says so: scrolling to its card would drop the first's save. */
    @Test
    fun aSaveBehindOneThatNeverEndsGivesUpAndLeavesItAlone() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            vm.cardSavers.register(2, savingCard(mutableListOf()))
            vm.saveAttachment(2, attachment("pgp/2"), tempDir(), RecordingTarget())
            val queued = RecordingTarget()
            vm.saveAttachment(1, attachment("pgp/1"), tempDir(), queued)
            testScheduler.advanceTimeBy(CARD_SAVE_WAIT_MS + 1)
            testScheduler.runCurrent()
            assertNull(vm.cardToShow.value)
            assertEquals(setOf(2L), vm.expanded.value)
            assertTrue(queued.removed)
            assertEquals(R.string.attachment_cant_save, vm.notices.first())
        }

    /** #2958 review: a card that composes by itself, as after a rotation, saves at once while another still saves. */
    @Test
    fun aCardBackByItselfDoesntWaitForAnotherSave() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            vm.cardSavers.register(2, savingCard(mutableListOf()))
            vm.saveAttachment(2, attachment("pgp/2"), tempDir(), RecordingTarget())
            val target = RecordingTarget()
            vm.saveAttachment(1, attachment("pgp/1"), tempDir(), target)
            val handed = mutableListOf<String>()
            vm.cardSavers.register(1, savingCard(handed))
            assertEquals(listOf("pgp/1"), handed)
            testScheduler.advanceTimeBy(CARD_SAVE_WAIT_MS + CARD_RETURN_WAIT_MS + 1)
            testScheduler.runCurrent()
            assertEquals("handed once", listOf("pgp/1"), handed)
            assertFalse(target.removed)
            assertNull("nothing left to bring back", vm.cardToShow.value)
        }

    /** #2958 review: a card passing by while another is scrolled to may be leaving, so it waits for its own turn. */
    @Test
    fun aCardThatComposesWhileAnotherIsBroughtBackWaitsForItsTurn() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            vm.saveAttachment(1, attachment("pgp/1"), tempDir(), RecordingTarget())
            vm.saveAttachment(2, attachment("pgp/2"), tempDir(), RecordingTarget())
            assertEquals(1L, vm.cardToShow.value)
            val handed = mutableListOf<String>()
            val targets = mutableListOf<app.mailcrane.ui.message.SaveTarget>()
            val passing = savingCard(handed)
            vm.cardSavers.register(2, passing)
            vm.cardSavers.register(1, savingCard(handed, targets))
            assertEquals("not to the card leaving", listOf("pgp/1"), handed)
            vm.cardSavers.unregister(2, passing)
            assertTrue(targets.single().copy(java.io.File("a.pdf")))
            assertEquals("brought back in its turn", 2L, vm.cardToShow.value)
            vm.cardSavers.register(2, savingCard(handed))
            assertEquals(listOf("pgp/1", "pgp/2"), handed)
        }

    /** #2958 review: a card on screen isn't given a save while the list is about to scroll to another. */
    @Test
    fun aSaveForACardOnScreenWaitsWhileAnotherIsBroughtBack() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            val handed = mutableListOf<String>()
            val targets = mutableListOf<app.mailcrane.ui.message.SaveTarget>()
            vm.cardSavers.register(2, savingCard(handed))
            vm.saveAttachment(1, attachment("pgp/1"), tempDir(), RecordingTarget())
            vm.saveAttachment(2, attachment("pgp/2"), tempDir(), RecordingTarget())
            assertEquals(emptyList<String>(), handed)
            vm.cardSavers.register(1, savingCard(handed, targets))
            assertEquals(listOf("pgp/1"), handed)
            assertTrue(targets.single().copy(java.io.File("a.pdf")))
            assertEquals(listOf("pgp/1", "pgp/2"), handed)
        }

    /** #2958 review: the scroll to another card could drop a plain part's save, which needs no card. */
    @Test
    fun aPlainPartIsSavedWithoutItsCardWhileAnotherIsBroughtBack() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            val handed = mutableListOf<String>()
            vm.cardSavers.register(4, savingCard(handed))
            vm.saveAttachment(1, attachment("pgp/1"), tempDir(), RecordingTarget())
            assertEquals(1L, vm.cardToShow.value)
            val target = RecordingTarget()
            vm.saveAttachment(4, attachment("2"), tempDir(), target)
            assertEquals("not to a card that may be leaving", emptyList<String>(), handed)
            assertEquals(1, target.copied.size)
            assertFalse(target.removed)
            assertEquals(R.string.attachment_saved, vm.notices.first())
        }

    /** #2958 review: after Back on the screen lock no answer may ever come, so the next save doesn't wait for one. */
    @Test
    fun aSaveWhosePromptClosedUnansweredHoldsUpNoOther() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            val targets = mutableListOf<app.mailcrane.ui.message.SaveTarget>()
            vm.cardSavers.register(2, savingCard(mutableListOf(), targets))
            vm.saveAttachment(2, attachment("pgp/2"), tempDir(), RecordingTarget())
            vm.saveAttachment(1, attachment("pgp/1"), tempDir(), RecordingTarget())
            assertNull("the first still runs", vm.cardToShow.value)
            targets.single().promptClosed()
            assertEquals(1L, vm.cardToShow.value)
        }

    /** #2958 review: closing ends a waiting save at once, so a card of a later visit never gets it. */
    @Test
    fun closingEndsASaveThatWaitsForItsCard() =
        runTest {
            val handOff = UndoHandOff()
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock(), handOff)
            val target = RecordingTarget()
            vm.saveAttachment(1, attachment("pgp/1"), tempDir(), target)
            vm.close()
            assertTrue(target.removed)
            assertEquals("said on the list", R.string.attachment_cant_save, handOff.notice.value?.message)
            vm.shown()
            assertEquals("not in a later visit", 0, vm.notices.items.value.size)
            val handed = mutableListOf<String>()
            vm.cardSavers.register(1, savingCard(handed))
            assertEquals(emptyList<String>(), handed)
        }

    /** #2958 review: closed before its first read, the next visit's read doesn't open the old save's card. */
    @Test
    fun closingBeforeTheFirstReadLeavesTheNextVisitAlone() =
        runTest {
            val core = FakeThreadCore().apply { firstReadGate = CompletableDeferred() }
            val vm = ConversationViewModel(core, FakeAppSettings(), THREAD, TestUndoClock())
            vm.saveAttachment(1, attachment("pgp/1"), tempDir(), RecordingTarget())
            vm.close()
            vm.shown()
            assertEquals(2, vm.messages.value?.size)
            assertEquals(setOf(2L), vm.expanded.value)
            assertNull(vm.cardToShow.value)
        }

    /** #2958 review: a save still queued behind another when the conversation closes opens no card after it. */
    @Test
    fun aSaveQueuedWhenTheConversationClosesOpensNothing() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            val targets = mutableListOf<app.mailcrane.ui.message.SaveTarget>()
            vm.cardSavers.register(2, savingCard(mutableListOf(), targets))
            vm.saveAttachment(2, attachment("pgp/2"), tempDir(), RecordingTarget())
            val queued = RecordingTarget()
            vm.saveAttachment(1, attachment("pgp/1"), tempDir(), queued)
            vm.close()
            targets.single().remove()
            assertEquals(setOf(2L), vm.expanded.value)
            vm.shown()
            assertEquals(setOf(2L), vm.expanded.value)
            assertNull(vm.cardToShow.value)
            testScheduler.advanceTimeBy(CARD_RETURN_WAIT_MS + 1)
            testScheduler.runCurrent()
            assertTrue(queued.removed)
        }

    /** #2958: a plain part needs no card, so nothing opens or moves. */
    @Test
    fun aPlainPartLeavesItsCardCollapsed() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            vm.saveAttachment(1, attachment("2"), tempDir(), RecordingTarget())
            assertEquals(setOf(2L), vm.expanded.value)
            assertNull(vm.cardToShow.value)
        }

    /** #2958: a later visit opens at its own place, not at the card an earlier one's save waited for. */
    @Test
    fun closingStopsShowingTheCard() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            val target = RecordingTarget()
            vm.saveAttachment(1, attachment("pgp/1"), tempDir(), target)
            vm.close()
            assertNull(vm.cardToShow.value)
            vm.shown()
            assertEquals(setOf(2L), vm.expanded.value)
            testScheduler.advanceTimeBy(CARD_RETURN_WAIT_MS + 1)
            testScheduler.runCurrent()
            assertTrue(target.removed)
            assertEquals(setOf(2L), vm.expanded.value)
        }

    /** #2958, #2959: a save named by the copy a card followed to shows the row that card is still in. */
    @Test
    fun aSaveNamedByTheCopyShowsTheRowItsCardIsIn() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            vm.followed(1, 9, ARCHIVE)
            vm.saveAttachment(9, attachment("pgp/1"), tempDir(), RecordingTarget())
            assertEquals(1L, vm.cardToShow.value)
            assertTrue(1L in vm.expanded.value)
        }

    /** #1871 review: a document picked with no save waiting is removed, never left empty. */
    @Test
    fun anUnclaimedDocumentIsRemoved() =
        runTest {
            val vm = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock())
            val target = RecordingTarget()
            vm.removeDocument(target)
            assertTrue(target.removed)
            assertTrue(target.copied.isEmpty())
        }

    /** #1871 review: the waiting save is the view model's saved state, so a layout change can't lose it. */
    @Test
    fun theWaitingSaveIsKeptInTheSavedState() {
        val saved = androidx.lifecycle.SavedStateHandle()
        val pending =
            app.mailcrane.ui.message
                .PendingSave(4, attachment("2"))
        ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock(), saved = saved)
            .waitingSave.pending = pending
        val again = ConversationViewModel(savingCore(), FakeAppSettings(), THREAD, TestUndoClock(), saved = saved)
        assertEquals(pending, again.waitingSave.pending)
    }
}
