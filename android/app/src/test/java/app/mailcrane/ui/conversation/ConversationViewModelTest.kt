package app.mailcrane.ui.conversation

import app.mailcrane.R
import app.mailcrane.core.ActionFailure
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
import app.mailcrane.core.UNDO_WINDOW_MS
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.settings.GatedAppSettings
import app.mailcrane.settings.SwipeAction
import app.mailcrane.ui.components.first
import app.mailcrane.ui.messagelist.TestUndoClock
import app.mailcrane.ui.messagelist.UndoOffer
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

internal const val THREAD = 5L
internal const val ACCOUNT = 3L
internal const val INBOX = 10L
internal const val ARCHIVE = 11L
internal const val PROJECTS = 12L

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

    override suspend fun listThreadMessages(threadId: Long): List<MessageSummary> {
        readFailure?.let { throw it }
        val seen = if (threadId == THREAD) thread else emptyList()
        if (reads++ == 0) firstReadGate?.await()
        return seen
    }

    /** When set, a swipe's core call waits for it, as a slow one would (#815). */
    var swipeGate: kotlinx.coroutines.CompletableDeferred<Unit>? = null

    override suspend fun swipeAction(
        messageId: Long,
        action: MessageAction,
        undoable: Boolean,
    ) {
        swipeGate?.await()
        actionFailure?.let { throw it }
        swiped += Triple(messageId, action, undoable)
        if (deleteRemoves && action == MessageAction.Delete) {
            thread = thread.filter { it.id != messageId }
            events.tryEmit(CoreEvent.MessagesChanged(INBOX))
        }
    }

    /** The messages Undo was asked for. */
    val undoAsked = mutableListOf<Long>()

    override suspend fun undoAction(messageId: Long): Boolean {
        undoAsked += messageId
        return true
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
    ) = emptyList<MessageSummary>()

    override suspend fun searchServer(
        folderId: Long,
        query: String,
    ) = ServerSearchResult(false, 0u, emptyList())

    override suspend fun searchAllAccounts(
        query: String,
        limit: Int,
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
}
