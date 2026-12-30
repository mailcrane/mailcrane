package app.mailcrane.ui.messagelist

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.AccountSyncFailure
import app.mailcrane.core.ActionFailure
import app.mailcrane.core.BlockCandidate
import app.mailcrane.core.BlockChoice
import app.mailcrane.core.BlockFailure
import app.mailcrane.core.BulkSelection
import app.mailcrane.core.ColourFlag
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.MessageAction
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.ThreadSummary
import app.mailcrane.core.UNDO_WINDOW_MS
import app.mailcrane.core.UNIFIED_FOLDER_ID
import app.mailcrane.settings.AppSettings
import app.mailcrane.settings.SwipeAction
import app.mailcrane.ui.components.PendingEvents
import app.mailcrane.ui.components.UndoClock
import app.mailcrane.ui.folders.takesMoves
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

data class MessageListState(
    /** The loaded part of the folder, newest first, as the core returned it. */
    val messages: List<MessageSummary> = emptyList(),
    /** The first read from the database hasn't finished. */
    val isLoading: Boolean = true,
    /** Pull-to-refresh (a folder sync) is running. */
    val isRefreshing: Boolean = false,
    /** Older messages are being loaded. */
    val isLoadingOlder: Boolean = false,
    /**
     * The last load of older messages failed: the end of the list asks again only when scrolled to anew, not by
     * itself as each load ends (#2172), so an offline list doesn't ask over and over.
     */
    val olderFailed: Boolean = false,
    /**
     * The last load of older messages met BUSY (a sync saving mail, which says nothing): the end of the list doesn't
     * ask again by itself until a read of the list works, as a sync's own changes read it, so it neither stalls nor
     * fetches page after page while the sync runs (#2172 review).
     */
    val olderBusy: Boolean = false,
    /** How many loads of older messages have ended: the list's end asks again after each, even two in a frame. */
    val olderLoadsEnded: Int = 0,
    /** The server has no older messages. */
    val endReached: Boolean = false,
    /** Reading the database failed and nothing could be shown. */
    val loadError: SyncErrorKind? = null,
    /** Show conversations instead of single messages (M4-02). */
    val grouped: Boolean = false,
    /** The conversations covering the loaded messages, newest first, when [grouped]. */
    val threads: List<ThreadSummary> = emptyList(),
    /** Selected message rows (M4-14). */
    val selectedMessages: Set<Long> = emptySet(),
    /** Selected conversation rows, by thread id, when [grouped]. */
    val selectedThreads: Set<Long> = emptySet(),
    /** How many selected messages a Delete would delete for good, while asking first; 0 when not asking. */
    val confirmDeleteForGood: Int = 0,
    /** The swiped conversation a "Delete for good?" is being asked about: its row stays swiped away (#579). */
    val deleteForGoodThread: Long? = null,
) {
    /** Multi-select is on: taps toggle rows and the top bar shows the bulk actions. */
    val selecting: Boolean get() = selectedMessages.isNotEmpty() || selectedThreads.isNotEmpty()

    /** How many rows are selected. */
    val selectedCount: Int get() = selectedMessages.size + selectedThreads.size

    /** Every row loaded in the list is selected, so More hides Select all (#1340). */
    val allRowsSelected: Boolean
        get() =
            // Fewer selected than rows shown can't be all of them: no need to list the rows on every drag step.
            selectedCount >= (if (grouped && threads.isNotEmpty()) threads.size else messages.size) &&
                rowTargets(this).all {
                    when (it) {
                        is RowTarget.Message -> it.id in selectedMessages
                        is RowTarget.Thread -> it.id in selectedThreads
                    }
                }

    /** Every selected row is read, so the top bar offers Mark unread. */
    val allSelectedRead: Boolean
        get() =
            messages.filter { it.id in selectedMessages }.all { it.isSeen } &&
                threads.filter { it.threadId in selectedThreads }.all { it.unreadCount == 0u }

    /** Every selected row is flagged, so the top bar offers Unflag. */
    val allSelectedFlagged: Boolean
        get() =
            messages.filter { it.id in selectedMessages }.all { it.isFlagged } &&
                threads.filter { it.threadId in selectedThreads }.all { it.isFlagged }

    /**
     * The colour flags every selected row has, ticked in the selection's sheet (#262): a ticked one clears,
     * an unticked one sets. A conversation counts the colours every one of its messages has (#944 review).
     */
    val selectedColourFlags: Set<ColourFlag>
        get() {
            val rows =
                messages.filter { it.id in selectedMessages }.map { it.colourFlags.toSet() } +
                    threads.filter { it.threadId in selectedThreads }.map { it.colourFlagsOnAll.toSet() }
            return rows.reduceOrNull { all, row -> all intersect row }.orEmpty()
        }

    /** The accounts of the selected rows (0 for rows outside the Unified Inbox, which name none). */
    val selectedAccounts: Set<Long>
        get() = messages.filter { it.id in selectedMessages }.mapTo(HashSet()) { it.accountId }
}

/** What the selection top bar can do to every selected row (M4-14). */
enum class BulkAction { READ, UNREAD, FLAG, UNFLAG, ARCHIVE, DELETE }

/**
 * The message list of one folder. All mail logic stays in the core: this only asks it for pages,
 * syncs and older messages, and re-reads when the core says something changed.
 */
@HiltViewModel(assistedFactory = MessageListViewModel.Factory::class)
class MessageListViewModel
    @AssistedInject
    constructor(
        private val core: MailboxCore,
        settings: AppSettings,
        @Assisted private val folderId: Long,
        private val clock: UndoClock,
        private val handOff: UndoHandOff = UndoHandOff(),
    ) : ViewModel() {
        @AssistedFactory
        interface Factory {
            fun create(folderId: Long): MessageListViewModel
        }

        /** The Unified Inbox (M4-01) rather than one folder. */
        private val unified = folderId == UNIFIED_FOLDER_ID

        private val _state = MutableStateFlow(MessageListState())
        val state: StateFlow<MessageListState> = _state.asStateFlow()

        /**
         * One-off sync failures, shown in a snackbar; held until shown, so a rotation can't drop one (#1149).
         * [SyncErrorKind.BUSY] is left out: another sync was saving mail at the same time and fetches it anyway
         * (issue #282). One equal to a failure still waiting isn't added again, so syncs failing while the list is away
         * give one snackbar, not one per sync.
         */
        val errors = PendingEvents<SyncErrorKind>(collapseEqual = true)

        /**
         * In the Unified Inbox, one account that couldn't sync while others did (#770): a sign-in to re-read the
         * accounts for, or a notice naming the account. [SyncErrorKind.BUSY] is left out, and repeats collapse, as for
         * [errors].
         */
        val accountFailures = PendingEvents<AccountSyncFailure>(collapseEqual = true)

        // In order, so a later notice never replaces an earlier one (#541), and each once while waiting, as
        // when a folder reset drops several changes at once. State, not a one-shot event: a notice whose
        // snackbar the list left mid-way (opening a message) is shown again on return (#680).
        private val _actionsUndone = MutableStateFlow<List<Int>>(emptyList())

        /**
         * The swipe settings (right, left); `null` until they're read, and the screen allows no swipe until
         * then, so a swipe right after a cold start never runs the default action instead of the stored one (#696).
         */
        val swipes: StateFlow<Pair<SwipeAction, SwipeAction>?> =
            combine(settings.swipeRight, settings.swipeLeft) { r, l -> r to l }
                .stateIn(viewModelScope, SharingStarted.Eagerly, null)

        // Only the newest: it replaces an older offer still showing, whose action then goes ahead. A queue
        // showed each offer only once the one before had gone, past the core's hold for it (#656). Shared with
        // search, which takes the reader's offers the same way (#1369).
        private val offers =
            HandedUndoOffers(handOff, clock) { offer ->
                val blocked = offer.blocked
                when {
                    blocked != null -> undoBlocked(core, blocked, notices)
                    offer is UndoOffer -> undo(offer.messageId)
                    offer is BulkUndoOffer -> undoBulk(offer.messageIds)
                }
            }

        /**
         * The Undo on offer: "Archived · Undo" and "Deleted · Undo" after a swipe, "3 archived · Undo" after a
         * bulk action (and "3 deleted for good", with no Undo). Shown for what is left of [UNDO_WINDOW_MS]
         * from when the action was applied ([undoTimeLeft]), then handed back with [undoOfferDone].
         */
        val undoOffer: StateFlow<ListUndoOffer?> = offers.offer

        /** What is left of [offer]'s Undo window now; 0 when it has passed. */
        fun undoTimeLeft(offer: ListUndoOffer): Long = offers.timeLeft(offer)

        /** An offer made elsewhere (a conversation that closed, #571), unless a newer one is on offer. */
        fun takeOffer(offer: ListUndoOffer) = offers.take(offer)

        /** Undo offers a closed conversation handed to the list (#815). */
        val handedOffers: StateFlow<HandedUndo?> = offers.handed

        /** Notices for swipes that completed after their conversation closed (#815). */
        val handedNotices: StateFlow<HandedNotice?> = offers.notices

        /** Whether this list takes what was handed for [accountId]: its own account's, or any in All inboxes (#839). */
        fun takesFor(
            accountId: Long,
            listAccount: Long?,
        ): Boolean = takesHandedFor(accountId, listAccount, unified)

        /** The list on screen takes a handed offer, unless another screen took it first (#1369). */
        fun takeHanded(handed: HandedUndo): Boolean = offers.takeHanded(handed)

        /** A handed notice was shown or dropped; true when this list took it and it is fresh enough to show (#839). */
        fun takeNotice(notice: HandedNotice): Boolean = offers.takeNotice(notice)

        /** The screen is done with [offer]; a newer offer made meanwhile stays. */
        fun undoOfferDone(offer: ListUndoOffer) = offers.done(offer)

        /** The snackbar's Undo for [offer], run once however often it's asked (#1135). */
        fun undoOnce(offer: ListUndoOffer) = offers.undoOnce(offer)

        /** One-off messages from swipes, as string resources, held until shown (#1149). */
        val notices = PendingEvents<Int>()

        /**
         * "3 deleted for good" after a bulk Delete that couldn't go to Trash: how many. Said, never silent, but not an
         * Undo offer: it mustn't replace a live Undo, nor be replaced by a newer one (#679 review).
         */
        val deletedForGood = PendingEvents<Int>()

        /** The senders last read, with the selection they were read for: another selection isn't offered them. */
        private val blockRead = MutableStateFlow<Pair<BulkSelection, List<BlockCandidate>>?>(null)

        /** Whom "Block sender" offers for the selection (#3025); empty hides it, also until a new one is read. */
        val blockCandidates: StateFlow<List<BlockCandidate>> =
            combine(_state, blockRead) { _, _ -> offeredToBlock() }
                .stateIn(viewModelScope, SharingStarted.Eagerly, emptyList())

        private val _blockSheet = MutableStateFlow<List<BlockCandidate>>(emptyList())

        /**
         * The open block sheet's senders (#3025); empty when it's closed. They stay as they were when it opened: a
         * sync may read them again meanwhile, and the rows must not change under a finger, nor the sheet close.
         */
        val blockSheet: StateFlow<List<BlockCandidate>> = _blockSheet.asStateFlow()

        /** Counts up when the selection's messages may have changed, so [blockCandidates] are read again. */
        private val blockStale = MutableStateFlow(0)

        /** A block is on its way to the core: a second tap does nothing. */
        private var blocking = false

        /** The row the last tap, long-press or drag started from: "Select to here" counts from it (#554). */
        private var anchor: RowTarget? = null

        /** A drag to select under way (#554): the selection when it began, and whether it selects. */
        private var drag: Pair<Selected, Boolean>? = null

        private val _moveTargets = MutableStateFlow<List<FolderSummary>?>(null)

        /** The folders to offer for the selection's Move while its dialog is open, else null. */
        val moveTargets: StateFlow<List<FolderSummary>?> = _moveTargets.asStateFlow()

        /**
         * The selection that "Delete for good" deletes once confirmed: a swiped conversation's (#552), else
         * null for the current selection.
         */
        private var pendingDelete: BulkSelection? = null

        // A delete is being counted or asked about. Set before the count is awaited, so a second swipe in the
        // meantime is dropped rather than asking twice or replacing the first (#579).
        private var deleteAsked = false

        /**
         * What to tell the user when queued changes couldn't be applied, as string resources, oldest first.
         * The screen shows the first and hands it back with [actionUndoneShown].
         */
        val actionsUndone: StateFlow<List<Int>> = _actionsUndone.asStateFlow()

        /** How many of the newest messages the list holds; grows as you scroll. */
        private var window = PAGE_SIZE

        private val reading = Mutex()

        private val _colourNotice = MutableStateFlow(false)

        // Accounts whose "shown" couldn't be saved: not raised again from this list (#944 review), or a failing
        // write would show the notice over and over.
        // Declared before `init` too, which reads it at once.
        private val unsaved = mutableSetOf<Long>()

        /**
         * Whether to say colours are kept on this phone (#262). Declared before `init`, which reads it at once with an immediate
         * dispatcher. State, not a one-off notice: only the list on
         * screen shows it, and it is marked shown ([colourNoticeShown]) once its snackbar has appeared.
         */
        val colourNotice: StateFlow<Boolean> = _colourNotice.asStateFlow()

        private var shownBefore = false

        /** The reads [retryAfterBusy] makes, cancelled by the next load. */
        private var busyRetry: Job? = null

        /**
         * BUSY answers in a row, loads and the reads after them, reset by a load that ends otherwise. It picks the
         * wait in [BUSY_RETRY_MS], so a `loadOlder` busy while reads work doesn't restart the backoff on every load.
         */
        private var busyStreak = 0

        init {
            // Follows the "Group by conversation" setting.
            viewModelScope.launch {
                settings.groupByConversation.distinctUntilChanged().collect { grouped ->
                    _state.update { it.copy(grouped = grouped) }
                    // Under the read lock: a read that finished after a reload must not put back conversations
                    // that reload had dropped (#1198 self-review).
                    reading.withLock { refreshThreads() }
                    pruneSelection()
                }
            }
        }

        private suspend fun read(
            offset: Int,
            limit: Int,
        ): List<MessageSummary> =
            if (unified) core.listUnifiedInbox(offset, limit) else core.listMessages(folderId, offset, limit)

        /** Re-reads the conversations for the loaded range, when grouping is on. */
        private suspend fun refreshThreads() {
            val threads = readThreads()
            _state.update { it.withThreads(threads) }
        }

        /**
         * The conversations for the loaded range: none while grouping is off or in the Unified Inbox, which
         * lists messages (conversations are per folder). Null when they couldn't be read; the error is posted.
         */
        private suspend fun readThreads(): List<ThreadSummary>? {
            if (!_state.value.grouped || unified) return emptyList()
            return try {
                // A window of N messages holds at most N conversations. Read in chunks the core accepts, as the
                // messages are: one read stopped the list at 500 conversations (#2134). New mail between two chunks
                // shifts the offset, so a conversation can come twice: the first stays, the next event repairs it.
                val size = window
                val out = ArrayList<ThreadSummary>(minOf(size, READ_CHUNK * 2))
                val seen = HashSet<Long>()
                var offset = 0
                while (offset < size) {
                    val want = minOf(READ_CHUNK, size - offset)
                    val chunk = core.listThreads(folderId, offset, want)
                    chunk.filterTo(out) { seen.add(it.threadId) }
                    offset += chunk.size
                    if (chunk.size < want) break
                }
                out
            } catch (e: SyncFailure.Failed) {
                if (e.kind != SyncErrorKind.BUSY) errors.post(e.kind)
                null
            }
        }

        /**
         * This state with [threads] from [readThreads]. Null keeps the conversations shown, less any conversation
         * of one whose message has left the list since [before]: it would show as a conversation row of a message
         * that's gone, and a swiped row would come back as it (#1198 self-review). One whose message was never
         * loaded (older than the loaded window) stays: it shows as a conversation row on purpose (#1772 review).
         * So does one whose message new mail pushed out of a full window, older than every message still loaded:
         * it's still in the folder (#1772 review). A window that isn't full had nothing pushed out, so there a
         * missing message has left. One archived from the bottom of a full window just as new mail came stays
         * as a conversation row until the next read; dropping a message that's still there would be worse.
         */
        private fun MessageListState.withThreads(
            threads: List<ThreadSummary>?,
            before: MessageListState = this,
            /** Whether the read that gave these messages filled the window it asked for. */
            full: Boolean = false,
        ): MessageListState =
            when {
                threads == null -> {
                    val now = messages.mapTo(HashSet(messages.size)) { it.id }
                    val oldest = messages.takeIf { full }?.minWithOrNull(LIST_ORDER)
                    val left =
                        before.messages.mapNotNullTo(HashSet()) { m ->
                            m.id.takeIf { it !in now && (oldest == null || LIST_ORDER.compare(m, oldest) >= 0) }
                        }
                    copy(threads = this.threads.filter { it.messageCount > 1u || it.newestMessageId !in left })
                }
                threads.isEmpty() && (!grouped || unified) -> copy(threads = emptyList())
                else ->
                    copy(
                        threads = threads,
                        // A conversation deleted for good holds its swiped row away until the list drops it
                        // (#882 review).
                        deleteForGoodThread = deleteForGoodThread?.takeIf { id -> threads.any { it.threadId == id } },
                    )
            }

        /** Long-press, or a tap while selecting: selects or deselects a message row. */
        fun toggleMessage(id: Long) {
            anchor = RowTarget.Message(id)
            _state.update {
                it.copy(
                    selectedMessages =
                        if (id in
                            it.selectedMessages
                        ) {
                            it.selectedMessages - id
                        } else {
                            it.selectedMessages + id
                        },
                )
            }
        }

        /** Selects or deselects a conversation row. */
        fun toggleThread(threadId: Long) {
            anchor = RowTarget.Thread(threadId)
            _state.update {
                it.copy(
                    selectedThreads =
                        if (threadId in
                            it.selectedThreads
                        ) {
                            it.selectedThreads - threadId
                        } else {
                            it.selectedThreads + threadId
                        },
                )
            }
        }

        /**
         * A long-press that may become a drag (#554): selects [target], or deselects it when it was
         * selected, and the drag that follows does the same to every row it passes.
         */
        fun startDragSelect(target: RowTarget) {
            val s = _state.value
            val base = Selected(s.selectedMessages, s.selectedThreads)
            val select =
                when (target) {
                    is RowTarget.Message -> target.id !in base.messages
                    is RowTarget.Thread -> target.id !in base.threads
                }
            anchor = target
            drag = base to select
            dragSelectTo(target)
        }

        /** The finger is over [target]: the rows from the long-pressed one to it follow the drag. */
        fun dragSelectTo(target: RowTarget) {
            val (base, select) = drag ?: return
            val from = anchor ?: return
            val rows = rowTargets(_state.value)
            // The list changed under the finger (a sync): the row the drag started from is gone, so it ends.
            if (from !in rows) {
                drag = null
                return
            }
            // Only rows still in the list: one a sync removed since the drag began doesn't come back (#554 review).
            val range = rangeSelection(rows, base, from, target, select)
            val shown = rows.toHashSet()
            setSelected(
                Selected(
                    range.messages.filterTo(HashSet()) { RowTarget.Message(it) in shown },
                    range.threads.filterTo(HashSet()) { RowTarget.Thread(it) in shown },
                ),
            )
        }

        /** The finger lifted. */
        fun endDragSelect() {
            drag = null
        }

        /**
         * TalkBack's "Select to here" (#554): selects every row from the one last tapped or long-pressed to
         * [target], so a range can be chosen without dragging.
         */
        fun selectTo(target: RowTarget) {
            val from = anchor ?: target
            val s = _state.value
            setSelected(
                rangeSelection(rowTargets(s), Selected(s.selectedMessages, s.selectedThreads), from, target, true),
            )
            anchor = target
        }

        /**
         * More's "Select all" (#1340): selects every row loaded in the list, as it shows them (messages, or
         * conversations while grouped). Rows further down load later and aren't included: the count says how many.
         */
        fun selectAll() {
            val rows = rowTargets(_state.value)
            setSelected(
                Selected(
                    rows.filterIsInstance<RowTarget.Message>().mapTo(HashSet()) { it.id },
                    rows.filterIsInstance<RowTarget.Thread>().mapTo(HashSet()) { it.id },
                ),
            )
        }

        private fun setSelected(selected: Selected) =
            _state.update { it.copy(selectedMessages = selected.messages, selectedThreads = selected.threads) }

        /** Back or the top bar's Clear: ends selection. */
        fun clearSelection() {
            pendingDelete = null
            anchor = null
            drag = null
            _state.update {
                it.copy(
                    selectedMessages = emptySet(),
                    selectedThreads = emptySet(),
                    confirmDeleteForGood = 0,
                )
            }
        }

        /** Runs [action] on every selected row through the core, then ends selection. */
        fun bulk(action: BulkAction) {
            // Delete may be permanent: it asks first when it would be.
            if (action == BulkAction.DELETE) return requestDelete()
            val coreAction =
                when (action) {
                    BulkAction.READ -> MessageAction.MarkRead
                    BulkAction.UNREAD -> MessageAction.MarkUnread
                    BulkAction.FLAG -> MessageAction.Flag
                    BulkAction.UNFLAG -> MessageAction.Unflag
                    BulkAction.ARCHIVE -> MessageAction.Archive
                    BulkAction.DELETE -> MessageAction.Delete
                }
            val kind =
                when (action) {
                    BulkAction.ARCHIVE -> BulkUndoKind.ARCHIVED
                    BulkAction.DELETE -> BulkUndoKind.DELETED
                    else -> null
                }
            runBulk(coreAction, kind)
        }

        /**
         * The selection's Move: offers [folders] (this folder's account, minus this folder), or in the Unified
         * Inbox the selected messages' account's folders. Messages from several accounts can't share a
         * destination, so that says so instead.
         */
        fun startMove(folders: List<FolderSummary>) {
            if (!unified) {
                _moveTargets.value = folders.filter { it.id != folderId && it.takesMoves }
                return
            }
            val accounts = _state.value.selectedAccounts
            val account = accounts.singleOrNull()
            viewModelScope.launch {
                if (account == null) {
                    notices.post(R.string.bulk_move_one_account)
                    return@launch
                }
                try {
                    _moveTargets.value =
                        core.listFolders(account).filter { it.role != FolderRole.INBOX && it.takesMoves }
                } catch (_: SyncFailure) {
                    notices.post(R.string.action_not_applied)
                }
            }
        }

        /** The Move dialog was closed without a pick. */
        fun cancelMove() {
            _moveTargets.value = null
        }

        /** The selection's Move, once a folder is picked. */
        fun bulkMove(folderId: Long) {
            _moveTargets.value = null
            runBulk(MessageAction.Move(folderId), BulkUndoKind.MOVED)
        }

        /**
         * The selection's Delete: asks the core how many messages it would delete for good (already in Trash,
         * or in an account without one). If any, the screen asks first; otherwise they go to Trash at once.
         */
        private fun requestDelete() {
            val selection = currentSelection() ?: return
            requestDeleteOf(selection, fromSelection = true)
        }

        private fun requestDeleteOf(
            selection: BulkSelection,
            fromSelection: Boolean,
        ) {
            if (deleteAsked) {
                // A swiped delete is still being counted: say so rather than doing nothing (#882 review).
                if (fromSelection) viewModelScope.launch { notices.post(R.string.delete_wait_for_other) }
                return
            }
            deleteAsked = true
            if (!fromSelection) _state.update { it.copy(deleteForGoodThread = selection.threadIds.firstOrNull()) }
            viewModelScope.launch {
                val forGood =
                    try {
                        core.countDeletedForGood(selection)
                    } catch (_: ActionFailure) {
                        deleteDone()
                        notices.post(R.string.action_not_applied)
                        return@launch
                    }
                if (forGood > 0) {
                    pendingDelete = if (fromSelection) null else selection
                    _state.update { it.copy(confirmDeleteForGood = forGood) }
                    return@launch
                }
                deleteDone()
                if (fromSelection) {
                    runBulk(MessageAction.Delete, BulkUndoKind.DELETED)
                } else {
                    runBulkOn(selection, MessageAction.Delete, BulkUndoKind.DELETED)
                }
            }
        }

        /** No delete is being asked about any more. */
        private fun deleteDone() {
            deleteAsked = false
            pendingDelete = null
            _state.update { it.copy(confirmDeleteForGood = 0, deleteForGoodThread = null) }
        }

        /** "Delete for good" in the dialog: deletes with no Undo, since a permanent delete can't promise one. */
        fun confirmDeleteForGood() {
            val swiped = pendingDelete
            val row = _state.value.deleteForGoodThread
            deleteAsked = false
            pendingDelete = null
            // The swiped row stays away until the list drops the conversation (#882 review): it springs back
            // only if nothing was deleted, or the list still has it once the usual wait is over.
            _state.update { it.copy(confirmDeleteForGood = 0) }
            if (swiped != null) {
                runBulkOn(swiped, MessageAction.Delete, undo = null) { changed ->
                    viewModelScope.launch {
                        if (changed) delay(SWIPE_REMOVE_TIMEOUT_MS)
                        _state.update { s ->
                            if (s.deleteForGoodThread == row) s.copy(deleteForGoodThread = null) else s
                        }
                    }
                }
            } else {
                runBulk(MessageAction.Delete, undo = null)
            }
        }

        /** The dialog was dismissed: nothing is deleted and the selection stays. */
        fun cancelDeleteForGood() = deleteDone()

        private fun currentSelection(): BulkSelection? {
            val current = _state.value
            if (!current.selecting) return null
            return BulkSelection(
                messageIds = current.selectedMessages.toList(),
                folderId = folderId,
                threadIds = current.selectedThreads.toList(),
            )
        }

        private fun runBulk(
            action: MessageAction,
            undo: BulkUndoKind?,
        ) {
            val selection = currentSelection() ?: return
            clearSelection()
            runBulkOn(selection, action, undo)
        }

        /** Runs [action] on [selection] through the core, offering Undo of kind [undo] if not null. */
        private fun runBulkOn(
            selection: BulkSelection,
            action: MessageAction,
            undo: BulkUndoKind?,
            /** Runs once the core answered: true when it changed something. */
            onSettled: (Boolean) -> Unit = {},
        ) {
            viewModelScope.launch {
                var changed = false
                try {
                    // Before the call: the core's hold starts inside it, so the Undo window must not
                    // start later than the hold does (#679 review).
                    val offeredAt = clock.now()
                    val applied = core.bulkAction(selection, action, undoable = undo != null)
                    when {
                        applied.messageIds.isEmpty() -> Unit
                        // Said, never silent, but with no Undo: it can't be promised for a permanent delete.
                        applied.deletedForGood -> deletedForGood.post(applied.messageIds.size)
                        undo != null -> offers.offer(BulkUndoOffer(applied.messageIds, undo, offeredAt))
                    }
                    // Messages a wake is moving right now were left out (#544): say so, never silently.
                    if (applied.skippedWaking > 0u) notices.post(R.string.bulk_skipped_waking)
                    changed = applied.messageIds.isNotEmpty()
                } catch (e: ActionFailure.NoArchiveFolder) {
                    notices.post(R.string.action_no_archive_folder)
                } catch (e: ActionFailure.AlreadyArchived) {
                    notices.post(R.string.bulk_already_archived)
                } catch (e: ActionFailure.MixedAccounts) {
                    notices.post(R.string.bulk_move_one_account)
                } catch (e: ActionFailure.Waking) {
                    // A message in the selection is coming back from snooze (#504); nothing was changed.
                    notices.post(R.string.action_waking)
                } catch (e: ActionFailure) {
                    notices.post(R.string.action_not_applied)
                }
                onSettled(changed)
            }
        }

        /**
         * Keeps [blockCandidates] at the selection's senders while the list is on screen (#3025). One read at a time,
         * and only the newest selection waits, so dragging over many rows doesn't queue a read for each. Read again
         * when the folder changes and after a refusal: a selected conversation may have other messages by then.
         */
        suspend fun followBlockCandidates() {
            val selections = _state.map { currentSelection() }.distinctUntilChanged()
            combine(selections, blockStale) { selection, _ -> selection }.conflate().collect { selection ->
                blockRead.value =
                    selection?.let {
                        try {
                            it to core.blockCandidates(it)
                        } catch (_: BlockFailure) {
                            null
                        }
                    }
            }
        }

        /** The senders read for what is selected now; none while its own read is still running. */
        private fun offeredToBlock(): List<BlockCandidate> =
            blockRead.value
                ?.takeIf { (selection, _) -> selection == currentSelection() }
                ?.second
                .orEmpty()

        /** Opens the sheet with the senders on offer now, if any. */
        fun openBlockSheet() {
            _blockSheet.value = offeredToBlock()
        }

        fun closeBlockSheet() {
            _blockSheet.value = emptyList()
        }

        /**
         * Blocks [choices] and moves their selected messages to Trash, with one Undo for both, then ends selection
         * (#3025). When the core refuses, nothing changed: it says why and the selection stays. The same when a
         * choice isn't on offer for the selection any more, as an open sheet keeps the senders it opened with.
         */
        fun block(choices: List<BlockChoice>) {
            if (blocking || choices.isEmpty()) return
            val candidates = offeredToBlock()
            if (!choices.all { choice -> candidates.any { it.offers(choice) } }) {
                notices.post(R.string.block_sender_messages_gone)
                return
            }
            blocking = true
            viewModelScope.launch {
                try {
                    // Before the call, as for bulk actions: the core's hold starts inside it.
                    val offeredAt = clock.now()
                    val applied = core.blockSenders(choices)
                    clearSelection()
                    val blocked = blockedUndo(applied, choices, candidates)
                    offers.offer(BulkUndoOffer(applied.messageIds, BulkUndoKind.DELETED, offeredAt, blocked))
                    if (applied.skippedWaking > 0u) notices.post(R.string.bulk_skipped_waking)
                } catch (e: BlockFailure) {
                    notices.post(blockRefusalText(e))
                    blockStale.update { it + 1 }
                } finally {
                    blocking = false
                }
            }
        }

        /** The bulk snackbar's Undo. */
        fun undoBulk(messageIds: List<Long>) {
            viewModelScope.launch {
                val result =
                    try {
                        core.undoBulk(messageIds)
                    } catch (_: ActionFailure) {
                        null
                    }
                when {
                    result == null -> notices.post(R.string.action_not_applied)
                    result.undone == 0u -> notices.post(R.string.swipe_undo_too_late)
                    result.tooLate > 0u -> notices.post(R.string.bulk_undo_partly_late)
                }
            }
        }

        /** Runs [action] on [message] through the core (never by changing the list alone). Not for MOVE. */
        fun swipe(
            message: MessageSummary,
            action: SwipeAction,
        ) {
            val (coreAction, undoable) = swipeCoreAction(message, action) ?: return
            run(message.id, coreAction, undoable, action)
        }

        /** The Move swipe, once a folder is picked. */
        fun move(
            messageId: Long,
            folderId: Long,
        ) = run(messageId, MessageAction.Move(folderId), undoable = false, swipe = SwipeAction.MOVE)

        /**
         * A swipe on a conversation row (#552): [action] on every message of [thread] in this folder, as
         * selecting the conversation and using the selection bar does, with the same Undo and the same
         * question before a delete that would be permanent. Read and flag go by the row: an unread
         * conversation is marked read, a flagged one unflagged. Not for MOVE.
         */
        fun swipeThread(
            thread: ThreadSummary,
            action: SwipeAction,
        ) {
            val selection = threadSelection(thread.threadId)
            when (action) {
                SwipeAction.NONE, SwipeAction.MOVE -> Unit
                SwipeAction.ARCHIVE -> runBulkOn(selection, MessageAction.Archive, BulkUndoKind.ARCHIVED)
                // One "Delete for good?" at a time: a second swiped delete while one waits is dropped, and its row
                // comes back (#560 review).
                SwipeAction.DELETE -> requestDeleteOf(selection, fromSelection = false)
                SwipeAction.READ_UNREAD ->
                    runBulkOn(
                        selection,
                        if (thread.unreadCount > 0u) MessageAction.MarkRead else MessageAction.MarkUnread,
                        undo = null,
                    )
                SwipeAction.FLAG ->
                    runBulkOn(
                        selection,
                        if (thread.isFlagged) MessageAction.Unflag else MessageAction.Flag,
                        undo = null,
                    )
            }
        }

        /** The Move swipe on a conversation row, once a folder is picked (#552). */
        fun moveThread(
            threadId: Long,
            folderId: Long,
        ) = runBulkOn(threadSelection(threadId), MessageAction.Move(folderId), BulkUndoKind.MOVED)

        private fun threadSelection(threadId: Long) =
            BulkSelection(messageIds = emptyList(), folderId = folderId, threadIds = listOf(threadId))

        /** The snackbar's Undo. */
        fun undo(messageId: Long) {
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

        private fun run(
            messageId: Long,
            action: MessageAction,
            undoable: Boolean,
            swipe: SwipeAction,
        ) {
            viewModelScope.launch {
                // Before the call, as for bulk actions: the core's hold starts inside it.
                val offeredAt = clock.now()
                val refused = runSwipeAction(core, messageId, action, undoable)
                when {
                    refused != null -> notices.post(refused)
                    undoable -> offers.offer(UndoOffer(messageId, swipe, offeredAt))
                }
            }
        }

        /**
         * [notice]'s snackbar has been shown; the same notice can come again later. One arriving while
         * its own snackbar is still on screen joins it rather than queueing a second, identical one: the
         * user is reading that very notice (#679 review).
         */
        fun actionUndoneShown(notice: Int) {
            _actionsUndone.update { it - notice }
        }

        init {
            viewModelScope.launch {
                core.events
                    .filter { it.isAbout(folderId) }
                    .collect {
                        blockStale.update { n -> n + 1 }
                        reload()
                    }
            }
            viewModelScope.launch {
                core.events
                    .filter { it is CoreEvent.ActionFailed }
                    .collect {
                        val notice = undoneMessage(it as CoreEvent.ActionFailed)
                        _actionsUndone.update { if (notice in it) it else it + notice }
                    }
            }
            viewModelScope.launch {
                reload()
                refresh()
            }
            // "Colours are kept on this phone" (#262): as it happens, and any a background replay couldn't
            // show. Listening first, then the first check, so an event between them isn't missed.
            viewModelScope.launch {
                core.events.filter { it is CoreEvent.ColourFlagsLocalOnly }.collect { checkColourNotices() }
            }
            viewModelScope.launch { checkColourNotices() }
        }

        private suspend fun checkColourNotices() {
            val pending =
                try {
                    core.pendingColourNotices()
                } catch (_: ActionFailure) {
                    return
                }
            if (pending.any { it !in unsaved }) _colourNotice.value = true
        }

        /**
         * The accounts to tell now, read again just before showing (#944 review): another folder's list may have
         * shown and marked them since this one raised its flag. Empty: nothing to show, and the flag goes down.
         */
        suspend fun colourNoticeAccounts(): List<Long> {
            val pending =
                try {
                    core.pendingColourNotices().filter { it !in unsaved }
                } catch (_: ActionFailure) {
                    emptyList()
                }
            if (pending.isEmpty()) _colourNotice.value = false
            return pending
        }

        /** The notice for [accounts] is on screen: exactly those are marked shown, not any added since. */
        fun colourNoticeShown(accounts: List<Long>) {
            _colourNotice.value = false
            viewModelScope.launch {
                for (account in accounts) {
                    try {
                        core.colourNoticeShown(account)
                    } catch (_: ActionFailure) {
                        // Shown again by the next list: better twice than never, but not again from this one.
                        unsaved += account
                    }
                }
                // One that arrived while it was on screen: shown next.
                checkColourNotices()
            }
        }

        /** Sets ([on]) or clears colour flag [flag] on the selection (#262), with Undo, then ends selecting. */
        fun colourFlagSelection(
            flag: ColourFlag,
            on: Boolean,
        ) = runBulk(MessageAction.ColourFlag(flag, on), BulkUndoKind.COLOURED)

        /**
         * The list is on screen again (back from a message or a conversation, which replace it in single
         * pane): re-reads what it shows, so a change it missed meanwhile, such as a conversation's count
         * after archiving one of its messages, is caught up (#745).
         */
        fun onShown() {
            // The first showing is the one init already reads for (#785 review).
            if (!shownBefore) {
                shownBefore = true
                return
            }
            viewModelScope.launch { reload() }
        }

        /** Syncs the folder with the server; progress shows until it finishes or fails. */
        fun refresh() {
            if (_state.value.isRefreshing) return
            _state.update { it.copy(isRefreshing = true) }
            viewModelScope.launch {
                try {
                    if (unified) {
                        val report = core.syncUnifiedInbox()
                        reload()
                        // One sign-in, so the accounts are read again, and one other failure: not a notice each.
                        val failures = report.failures.filter { it.kind != SyncErrorKind.BUSY }
                        failures.firstOrNull { it.kind == SyncErrorKind.SIGN_IN_AGAIN }?.let {
                            accountFailures.post(it)
                        }
                        failures.firstOrNull { it.kind != SyncErrorKind.SIGN_IN_AGAIN }?.let {
                            accountFailures.post(it)
                        }
                    } else {
                        core.syncFolder(folderId)
                        reload()
                    }
                } catch (e: SyncFailure.Failed) {
                    postSyncFailure(e.kind)
                } finally {
                    _state.update { it.copy(isRefreshing = false) }
                }
            }
        }

        /**
         * The conversations [messageIds] are in (#2336): the threads view marks and scrolls to their rows. Empty when
         * the read fails: the list then stays as it is, with no row marked.
         */
        suspend fun openThreadIds(messageIds: List<Long>): Set<Long> =
            try {
                core.threadIdsOf(messageIds).values.toSet()
            } catch (_: SyncFailure) {
                emptySet()
            }

        /**
         * The list is near its end. Shows more stored messages if there are any, otherwise asks the
         * server for one more page. Does nothing while a call is running or once the end is reached.
         */
        fun loadMore() {
            val current = _state.value
            if (current.isLoading || current.isLoadingOlder || current.endReached) return
            busyRetry?.cancel()
            _state.update { it.copy(isLoadingOlder = true, olderFailed = false, olderBusy = false) }
            viewModelScope.launch {
                var failed = false
                var busy = false
                try {
                    val shown = _state.value.messages.size
                    val moreStored = shown >= window
                    window = shown + PAGE_SIZE
                    if (moreStored) appendStored()
                    if (_state.value.messages.size == shown) {
                        val stored = if (unified) 0 else core.loadOlder(folderId, PAGE_SIZE)
                        if (stored == 0) {
                            _state.update { it.copy(endReached = true) }
                        } else {
                            // A failed read counts as a failed load, so the list's end doesn't ask again by
                            // itself and fetch page after page while the database can't be read (#2172 review).
                            // BUSY is marked apart: nothing was said, and the next read of the list shows the page.
                            val read = reload()
                            busy = read == SyncErrorKind.BUSY
                            failed = read != null && !busy
                        }
                    }
                } catch (e: SyncFailure.Failed) {
                    // BUSY is said nowhere, so it isn't marked failed, which only scrolling back clears: the next
                    // read of the list asks again (#2172 review).
                    busy = e.kind == SyncErrorKind.BUSY
                    failed = !busy
                    postSyncFailure(e.kind)
                } finally {
                    // In one update: the list's end reads both as the load ends (#2172).
                    _state.update {
                        it.copy(
                            isLoadingOlder = false,
                            olderFailed = failed,
                            olderBusy = busy,
                            olderLoadsEnded = it.olderLoadsEnded + 1,
                        )
                    }
                    busyStreak = if (busy) busyStreak + 1 else 0
                    if (busy) retryAfterBusy()
                }
            }
        }

        /**
         * After a load met BUSY, reads the list again after [BUSY_RETRY_MS], each wait doubled, until a read works,
         * which clears [MessageListState.olderBusy] so the list's end asks again (#2172 review). Not only a change to
         * this folder ends BUSY: another folder's sync or a body download holds the database too, and says nothing
         * here. After the last try ([busyStreak] past the list, loads included), or a read failing otherwise, the load
         * counts as failed: scrolling back asks.
         */
        private fun retryAfterBusy() {
            busyRetry?.cancel()
            busyRetry =
                viewModelScope.launch {
                    while (busyStreak <= BUSY_RETRY_MS.size) {
                        delay(BUSY_RETRY_MS[busyStreak - 1])
                        if (!_state.value.olderBusy) return@launch
                        val read = reload()
                        if (read == null) return@launch
                        if (read != SyncErrorKind.BUSY) break
                        busyStreak++
                    }
                    _state.update { if (it.olderBusy) it.copy(olderBusy = false, olderFailed = true) else it }
                }
        }

        /** Posts a failed refresh or "load older" of this folder, unless [shownAfterSyncFailure] keeps it quiet. */
        private suspend fun postSyncFailure(kind: SyncErrorKind) {
            // Only a NOT_FOUND asks whether the folder is still stored; a failed read counts as still there.
            val gone =
                kind == SyncErrorKind.NOT_FOUND &&
                    !unified &&
                    try {
                        !core.folderExists(folderId)
                    } catch (_: SyncFailure) {
                        false
                    }
            if (shownAfterSyncFailure(kind, folderGone = gone)) errors.post(kind)
        }

        /** Drops selected rows that left the list (moved, deleted, or changed elsewhere). */
        private fun pruneSelection() =
            _state.update { s ->
                // A swiped conversation's "Delete for good?" has no selection behind it: keep it until it's
                // answered (#560 review).
                if (!s.selecting) return@update if (pendingDelete != null) s else s.copy(confirmDeleteForGood = 0)
                val ids = s.messages.mapTo(HashSet()) { it.id }
                val threads = s.threads.mapTo(HashSet()) { it.threadId }
                s.copy(
                    selectedMessages = s.selectedMessages.filterTo(HashSet()) { it in ids },
                    // Conversation rows only show while grouping is on.
                    selectedThreads =
                        if (s.grouped) {
                            s.selectedThreads.filterTo(
                                HashSet(),
                            ) { it in threads }
                        } else {
                            emptySet()
                        },
                )
            }

        /** Re-reads the loaded range from the database; why the read failed (it says so itself), or null. */
        private suspend fun reload(): SyncErrorKind? =
            reading.withLock {
                try {
                    // The window this read asks for: a scroll can grow it while the conversations are read
                    // (#1772 self-review).
                    val size = window
                    val messages = readWindow(size)
                    // Messages and conversations in one update: a conversation of one whose message had already
                    // gone showed as a conversation row for a frame before it went too (#1198).
                    val threads = readThreads()
                    _state.update {
                        it
                            .copy(messages = messages, isLoading = false, loadError = null, olderBusy = false)
                            .withThreads(threads, it, full = messages.size >= size)
                    }
                    pruneSelection()
                    null
                } catch (e: SyncFailure.Failed) {
                    if (_state.value.messages.isEmpty()) {
                        _state.update { it.copy(isLoading = false, loadError = e.kind) }
                    } else {
                        if (e.kind != SyncErrorKind.BUSY) errors.post(e.kind)
                    }
                    e.kind
                }
            }

        /**
         * Reads only the next page after the loaded ones, so scrolling a large folder doesn't re-read
         * everything above. A change while reading is caught by the core event that follows it.
         */
        private suspend fun appendStored() {
            reading.withLock {
                val loaded = _state.value.messages
                val size = window
                val next = read(loaded.size, size - loaded.size)
                // A reload may have run meanwhile; drop rows already in the list.
                val known = loaded.mapTo(HashSet(loaded.size)) { it.id }
                val threads = readThreads()
                _state.update {
                    val messages = loaded + next.filter { m -> m.id !in known }
                    it.copy(messages = messages).withThreads(threads, it, full = next.size >= size - loaded.size)
                }
            }
        }

        /** The newest [size] messages, read in chunks the core accepts. */
        private suspend fun readWindow(size: Int): List<MessageSummary> {
            val out = ArrayList<MessageSummary>(size)
            while (out.size < size) {
                val want = minOf(READ_CHUNK, size - out.size)
                val chunk = read(out.size, want)
                out += chunk
                if (chunk.size < want) break
            }
            return out
        }

        companion object {
            /** The core's list order, oldest first: by date, then id (`ORDER BY date DESC, id DESC` reversed). */
            private val LIST_ORDER = compareBy<MessageSummary>({ it.date }, { it.id })

            /** Messages added per scroll step, and per `load_older` call. */
            const val PAGE_SIZE = 50

            /** The waits before each read again after BUSY (#2172 review): a few seconds in all, then it's left. */
            internal val BUSY_RETRY_MS = listOf(1_000L, 2_000L, 4_000L)

            /** Rows per database read; at most the core's limit of 500. */
            const val READ_CHUNK = 250

            /** Ask for more when the last visible row is this close to the end. */
            const val LOAD_MORE_THRESHOLD = 20
        }
    }

/** What a bulk action did, for its snackbar. */
enum class BulkUndoKind { ARCHIVED, DELETED, DELETED_FOR_GOOD, MOVED, COLOURED }

/** An Undo the list offers, made at [offeredAt] on the ViewModel's [UndoClock] (#656). */
sealed interface ListUndoOffer {
    val offeredAt: Long

    /** Set when the action was "Block sender" (#3025): Undo then unblocks too, through [undoBlocked]. */
    val blocked: BlockedUndo?
}

/**
 * Undo is offered for [messageIds] after a bulk action (M4-14); never for [BulkUndoKind.DELETED_FOR_GOOD],
 * which is said through [MessageListViewModel.deletedForGood].
 */
data class BulkUndoOffer(
    val messageIds: List<Long>,
    val kind: BulkUndoKind,
    override val offeredAt: Long,
    override val blocked: BlockedUndo? = null,
) : ListUndoOffer

/** Undo is offered for [messageId] after [action] (archive or delete). */
data class UndoOffer(
    val messageId: Long,
    val action: SwipeAction,
    override val offeredAt: Long,
    override val blocked: BlockedUndo? = null,
) : ListUndoOffer

private fun CoreEvent.isAbout(folderId: Long): Boolean =
    when (this) {
        // The Unified Inbox shows several folders: any change may concern it.
        is CoreEvent.MessagesChanged -> folderId == UNIFIED_FOLDER_ID || this.folderId == folderId
        is CoreEvent.FolderChanged -> folderId == UNIFIED_FOLDER_ID || this.folderId == folderId
        is CoreEvent.SyncError -> false
        is CoreEvent.ActionFailed -> false
        is CoreEvent.ColourFlagsLocalOnly -> false
        is CoreEvent.BackgroundDownloadEnded -> false
    }

/**
 * The message for a change that couldn't be applied: the server refused it (and it was undone); the folder was
 * refreshed from the server, so changes queued there no longer point at the right messages (#517); or a move or
 * delete was partly done then and couldn't be finished (#541).
 */
internal fun undoneMessage(failed: CoreEvent.ActionFailed): Int =
    when (failed.reason) {
        SyncErrorKind.FOLDER_RESET -> R.string.action_dropped_folder_reset
        SyncErrorKind.FOLDER_RESET_UNFINISHED -> R.string.action_unfinished_folder_reset
        SyncErrorKind.NOT_FOUND -> R.string.action_undone_folder_gone
        else -> R.string.action_undone
    }

/**
 * Whether a failed refresh or "load older" of one folder posts its error. Not [SyncErrorKind.BUSY]: another sync
 * was saving mail at the same time and fetches it anyway. Not a [SyncErrorKind.NOT_FOUND] whose folder is no longer
 * stored ([folderGone]): it was deleted on the server, the core has removed it, and the `FolderChanged` that follows
 * makes the drawer open the inbox (#1447). A `NOT_FOUND` for a folder still stored (a JMAP folder with no mailbox)
 * is shown.
 */
internal fun shownAfterSyncFailure(
    kind: SyncErrorKind,
    folderGone: Boolean,
): Boolean = kind != SyncErrorKind.BUSY && !(kind == SyncErrorKind.NOT_FOUND && folderGone)
