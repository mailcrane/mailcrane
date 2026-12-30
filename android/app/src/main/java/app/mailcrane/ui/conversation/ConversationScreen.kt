package app.mailcrane.ui.conversation

import android.content.Context
import android.content.res.Resources
import android.net.Uri
import android.text.format.DateFormat
import androidx.activity.compose.LocalActivity
import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelStoreOwner
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import androidx.lifecycle.viewModelScope
import androidx.lifecycle.viewmodel.compose.LocalViewModelStoreOwner
import androidx.lifecycle.viewmodel.compose.rememberViewModelStoreOwner
import app.mailcrane.NavLog
import app.mailcrane.R
import app.mailcrane.core.ActionFailure
import app.mailcrane.core.ArrivalKey
import app.mailcrane.core.AttachmentInfo
import app.mailcrane.core.BulkSelection
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.InlinePart
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.MessageAction
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.ReplyKind
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.UNDO_WINDOW_MS
import app.mailcrane.settings.AppSettings
import app.mailcrane.settings.MarkReadMode
import app.mailcrane.settings.SwipeAction
import app.mailcrane.ui.components.CollectPending
import app.mailcrane.ui.components.MailcraneTopBar
import app.mailcrane.ui.components.PendingEvents
import app.mailcrane.ui.components.RecentKeys
import app.mailcrane.ui.components.UndoClock
import app.mailcrane.ui.components.UndoSnackbarHost
import app.mailcrane.ui.components.dismissShownUndo
import app.mailcrane.ui.components.followUndoOffers
import app.mailcrane.ui.components.tapThroughFling
import app.mailcrane.ui.compose.ComposePrefill
import app.mailcrane.ui.compose.ReplyRequest
import app.mailcrane.ui.folders.takesMoves
import app.mailcrane.ui.message.DeleteThisForGoodDialog
import app.mailcrane.ui.message.DocumentTarget
import app.mailcrane.ui.message.GONE_KINDS
import app.mailcrane.ui.message.LaidOut
import app.mailcrane.ui.message.LinkPreviewDialog
import app.mailcrane.ui.message.MessageBodyContent
import app.mailcrane.ui.message.MessageEffect
import app.mailcrane.ui.message.MessageState
import app.mailcrane.ui.message.MessageViewModel
import app.mailcrane.ui.message.MessageWebView
import app.mailcrane.ui.message.MoveDialog
import app.mailcrane.ui.message.PendingSave
import app.mailcrane.ui.message.SaveTarget
import app.mailcrane.ui.message.WaitingSave
import app.mailcrane.ui.message.actionRefusalText
import app.mailcrane.ui.message.attachmentCacheDir
import app.mailcrane.ui.message.attachmentNoticeText
import app.mailcrane.ui.message.followLink
import app.mailcrane.ui.message.isProtectedPart
import app.mailcrane.ui.message.openAttachment
import app.mailcrane.ui.message.quoteHeader
import app.mailcrane.ui.message.rememberAttachmentHandlers
import app.mailcrane.ui.message.rememberSaveAs
import app.mailcrane.ui.message.removeDocument
import app.mailcrane.ui.message.unsubscribeNoticeText
import app.mailcrane.ui.messagelist.FollowOpenRow
import app.mailcrane.ui.messagelist.HandedUndo
import app.mailcrane.ui.messagelist.MessageRow
import app.mailcrane.ui.messagelist.RowDateStyle
import app.mailcrane.ui.messagelist.SWIPE_REMOVE_TIMEOUT_MS
import app.mailcrane.ui.messagelist.SwipeHandlers
import app.mailcrane.ui.messagelist.SwipeableRow
import app.mailcrane.ui.messagelist.UndoHandOff
import app.mailcrane.ui.messagelist.UndoOffer
import app.mailcrane.ui.messagelist.currentBar
import app.mailcrane.ui.messagelist.currentMinute
import app.mailcrane.ui.messagelist.errorText
import app.mailcrane.ui.messagelist.formatConversationDate
import app.mailcrane.ui.messagelist.runSwipeAction
import app.mailcrane.ui.messagelist.senderLabel
import app.mailcrane.ui.messagelist.showListUndo
import app.mailcrane.ui.messagelist.swipeA11yLabel
import app.mailcrane.ui.messagelist.swipeActions
import app.mailcrane.ui.messagelist.swipeCoreAction
import app.mailcrane.ui.messagelist.undoBlocked
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.mapNotNull
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import java.time.ZonedDateTime
import java.util.Locale
import app.mailcrane.ui.components.undoTimeLeft as timeLeftOf

/** The messages of one conversation, oldest first, across folders (M4-02). */
@HiltViewModel(assistedFactory = ConversationViewModel.Factory::class)
class ConversationViewModel
    @AssistedInject
    constructor(
        private val core: MailboxCore,
        settings: AppSettings,
        @Assisted("thread") private val threadId: Long,
        private val clock: UndoClock,
        private val handOff: UndoHandOff = UndoHandOff(),
        /** The Trash or Spam folder whose row opened it, whose messages it shows (#2150); null reads across folders. */
        @Assisted("origin") private val originFolderId: Long? = null,
        /** Holds the save waiting for the save-as picker's answer (#1871 review). */
        saved: SavedStateHandle = SavedStateHandle(),
    ) : ViewModel() {
        @AssistedFactory
        interface Factory {
            fun create(
                @Assisted("thread") threadId: Long,
                @Assisted("origin") originFolderId: Long?,
            ): ConversationViewModel
        }

        private val _messages = MutableStateFlow<List<MessageSummary>?>(null)

        /** Null while loading. */
        val messages: StateFlow<List<MessageSummary>?> = _messages.asStateFlow()

        private val _loadFailed = MutableStateFlow(false)

        /**
         * The last read failed (#781). With nothing read yet, the screen says so with Try again rather than
         * loading forever (#798 review); otherwise the messages read before stay.
         */
        val loadFailed: StateFlow<Boolean> = _loadFailed.asStateFlow()

        private val _readThisVisit = MutableStateFlow(false)

        /**
         * [messages] come from a read made during this visit (#1846). The view model outlives a close, so a reopened
         * conversation's first frame still holds the list of the visit before; only a read made since may close the
         * screen as empty or be reported as shown. Cleared at [close], before the next visit's first frame, and set
         * by a read started after it.
         */
        val readThisVisit: StateFlow<Boolean> = _readThisVisit.asStateFlow()

        /**
         * One-off messages from swipes and failed reads, as string resources, held until shown (#1149). Before init:
         * a failing first read sends a notice (#781).
         */
        val notices = PendingEvents<Int>()

        /**
         * The swipe settings (right, left): a conversation's messages swipe as list rows do (#552). `null` until
         * they're read, and no swipe is allowed until then, so a swipe right after a cold start never runs the
         * default action instead of the stored one (#696).
         */
        val swipes: StateFlow<Pair<SwipeAction, SwipeAction>?> =
            combine(settings.swipeRight, settings.swipeLeft) { r, l -> r to l }
                .stateIn(viewModelScope, SharingStarted.Eagerly, null)

        private val _undo = MutableStateFlow(SwipeUndo())

        /**
         * Swipes still waiting for the core, and the Undo to offer for the last one that removed a message.
         * State, not a stream: the screen waits for the swipes and hands the offer to the list if it closes
         * (#571), and nothing is left over for the next time the conversation opens.
         */
        val undo: StateFlow<SwipeUndo> = _undo.asStateFlow()

        // Set when the screen really closed (#815): what completes after that goes to the list.
        private var closed = false

        // Counts the closes, so each visit has its number (#2006, #1846): a delete started before one belongs to a
        // screen that is gone, and a read started before one never counts for the visit after it, even when the
        // conversation was opened again (which resets [closed]) before the core answered.
        private var closes = 0

        private val _moveTargets = MutableStateFlow<Pair<Long, List<FolderSummary>>?>(null)

        /** While a Move swipe's dialog is open: the message, and the folders of its account to offer. */
        val moveTargets: StateFlow<Pair<Long, List<FolderSummary>>?> = _moveTargets.asStateFlow()

        // The account of the message the Move dialog is for (#839).
        private var movingAccount = 0L

        private var loading: Job? = null

        // Main thread only: offers already undone, by an Undo's click or its snackbar's coroutine (#1135).
        private val undone = RecentKeys<UndoOffer>()

        // Main thread only: every message this conversation has shown, so an offer for one archived from the
        // reader is still recognised once a reload has dropped it (#1369 review).
        private val seen = HashSet<Long>()

        /**
         * Undo offers handed over and not yet taken: a message opened from this conversation and archived or
         * deleted in the reader hands its Undo here, as it does to the list (#1369).
         */
        val handedOffers: StateFlow<HandedUndo?> = handOff.pending

        private val _expanded = MutableStateFlow<Set<Long>>(emptySet())

        /**
         * The messages shown with their body (#1383): at the first read, the newest and the unread; then each new
         * one that is unread or the newest, and whatever the user expands. An id is never dropped by a reload, so
         * a message archived while expanded comes back expanded after an Undo.
         */
        val expanded: StateFlow<Set<Long>> = _expanded.asStateFlow()

        /** The composed cards' Save as (#1871 review): here, so a result after a recreate finds the cards again. */
        internal val cardSavers = CardSavers()

        /**
         * The conversation's save waiting for the save-as picker's answer (#1871 review): here, not in the
         * composition, as a rotation across the layout switch composes the conversation in another place.
         */
        internal val waitingSave =
            WaitingSave(
                saved,
                if (originFolderId ==
                    null
                ) {
                    "save-as-thread-$threadId"
                } else {
                    "save-as-thread-$threadId-in-$originFolderId"
                },
            )

        private val _cardToShow = MutableStateFlow<Long?>(null)

        /** The message whose card a save-as result waits for (#2958), to scroll to if it's off screen; else null. */
        val cardToShow: StateFlow<Long?> = _cardToShow.asStateFlow()

        // Held while a card is brought back for a save-as result (#2958).
        private val bringingBack = Mutex()

        // Whether [bringingBack]'s holder scrolls to its card now, and how often one did: any other card may then be on
        // its way off screen.
        private var bringing = false
        private var brought = 0

        // The save-as results waiting for a card (#2958), which end with the visit.
        private val cardWaits = mutableSetOf<Job>()
        private val cardSaves = CardSaves()

        /**
         * The conversation's save-as result (#1871 review): [attachment] of [messageId] goes into the picked
         * document [target]. Its card's view model saves it when the card is composed, asking for the screen lock
         * there if the key needs it (#2764). With no card, or while another is brought back, which could scroll this one
         * off and drop its save, the core writes a plain part from the message and part alone; a decrypted part needs its
         * card's keys and prompt, so its card is expanded and brought on screen ([cardBack], #2958), or it says it can't
         * save. Whenever nothing is copied here, [target] is removed, as the card does.
         *
         * A save names the copy its card showed (#2959). One moved again before the result is gone, and can't be saved.
         */
        fun saveAttachment(
            messageId: Long,
            attachment: AttachmentInfo,
            dir: java.io.File,
            target: SaveTarget,
            waitMs: Long = CARD_RETURN_WAIT_MS,
        ) {
            // The copy its card followed the message to while the picker was open, if any (#748): the original is gone.
            val id = follows[messageId]?.first ?: messageId
            // Before any wait: a save queued when the conversation closes is no later visit's.
            val visit = closes
            viewModelScope.launch {
                // The document is the card's once handed to it, or kept once copied into.
                var kept = false
                try {
                    val protected = isProtectedPart(attachment.partId)
                    val card = cardSavers.now(id)
                    when {
                        card != null && !bringing -> {
                            cardSaves.hand(card, attachment, target)
                            kept = true
                        }
                        protected -> {
                            onceCardReturns(id, visit, waitMs) { back ->
                                cardSaves.hand(back, attachment, target)
                                kept = true
                            }
                            if (!kept) cardNeverCame(id, visit)
                        }
                        else -> {
                            kept = plainFile(id, attachment.partId, dir)?.let { target.copy(it) } == true
                            notices.post(if (kept) R.string.attachment_saved else R.string.attachment_cant_save)
                        }
                    }
                } finally {
                    if (!kept) withContext(NonCancellable) { target.remove() }
                }
            }
        }

        /**
         * A save's card didn't come: said here, or on the list once [visit], the [closes] the save came in, is over
         * (#2958), as for a refused swipe (#815). Kept for a later visit it would seem to be about that one.
         */
        private fun cardNeverCame(
            id: Long,
            visit: Int,
        ) {
            val list = _messages.value.orEmpty()
            val account = list.firstOrNull { it.id == rowOf(id, list) }?.accountId
            if (visit != closes && account != null) {
                handOff.notice(R.string.attachment_cant_save, account, clock.now())
            } else {
                notices.post(R.string.attachment_cant_save)
            }
        }

        /**
         * Calls [hand] once with the Save as of message [id]'s card. A card that composes by itself, as after a
         * rotation, gets it at once, even while another card saves. Otherwise its card is brought back ([cardBack]): one
         * at a time, once no card is saving, as bringing it on screen could scroll that one off, which drops its save.
         * Returns without calling [hand] if no card comes, if another is still saving after [CARD_SAVE_WAIT_MS], or once
         * the conversation closes.
         */
        private suspend fun onceCardReturns(
            id: Long,
            visit: Int,
            waitMs: Long,
            hand: (CardSave) -> Unit,
        ) = coroutineScope {
            val turn =
                launch {
                    bringingBack.withLock {
                        if (!cardSaves.awaitNone(CARD_SAVE_WAIT_MS)) return@withLock
                        brought++
                        bringing = true
                        try {
                            cardBack(id, visit, waitMs)?.let(hand)
                        } finally {
                            bringing = false
                        }
                    }
                }
            cardWaits += turn
            // Only until any card is brought back: from then on this one may be on its way off screen, so it waits for
            // its turn.
            val at = brought.takeUnless { bringing }
            val byItself =
                launch {
                    cardSavers.first(id) { card -> (brought == at).also { if (it) hand(card) } }
                    turn.cancel()
                }
            try {
                turn.join()
            } finally {
                cardWaits -= turn
            }
            byItself.cancel()
        }

        /**
         * The Save as of message [id]'s card, brought back within [waitMs] (#2958): after a process death only the
         * newest and unread messages come back expanded, and a card off screen isn't composed. Its message is expanded
         * once it's listed, and [cardToShow] has the screen scroll to it. Null if the card doesn't come: the message is
         * then collapsed again if this expanded it. Nothing is opened or scrolled once [visit], the [closes] the save
         * came in, is over. A card that comes stays expanded, as it was at the tap.
         */
        private suspend fun cardBack(
            id: Long,
            visit: Int,
            waitMs: Long,
        ): CardSave? =
            coroutineScope {
                var expandedHere: Long? = null
                val showing =
                    launch {
                        val row = _messages.mapNotNull { list -> list?.let { rowOf(id, it) } }.first()
                        // Closed since the save came: a later visit opens at its own place.
                        if (visit != closes) return@launch
                        if (row !in _expanded.value) {
                            expandedHere = row
                            _expanded.update { it + row }
                        }
                        _cardToShow.value = row
                    }
                val card = cardSavers.await(id, waitMs)
                showing.cancel()
                _cardToShow.value = null
                // Not in a later visit, which set its own expanded messages.
                if (card == null && visit == closes) expandedHere?.let { row -> _expanded.update { it - row } }
                card
            }

        /** The row of [messages] whose card shows [id]: its own, or the original its card followed to [id] (#748). */
        private fun rowOf(
            id: Long,
            messages: List<MessageSummary>,
        ): Long? {
            val listed = messages.mapTo(HashSet()) { it.id }
            return id.takeIf { it in listed }
                ?: follows.entries.firstOrNull { (row, copy) -> copy.first == id && row in listed }?.key
        }

        /** A plain (not decrypted) part written into [dir] by the core, with no card; null if it couldn't be. */
        private suspend fun plainFile(
            messageId: Long,
            partId: String,
            dir: java.io.File,
        ): java.io.File? =
            try {
                dir.mkdirs()
                java.io.File(core.saveAttachment(messageId, partId, dir.path))
            } catch (_: app.mailcrane.core.AttachmentFailure) {
                null
            }

        private val _revealedFolds = MutableStateFlow<Set<Long>>(emptySet())

        /** The folds opened into their rows (#1383), by the ids of every message in each. */
        val revealedFolds: StateFlow<Set<Long>> = _revealedFolds.asStateFlow()

        // Whether a read has set the messages expanded at open (#1383).
        private var expandedAtOpen = false

        // Main thread only: the list shown when the conversation closed, kept while a reopen reads again. A reread
        // that fails with a passing failure puts it back, so a reopen never shows only the error where the user had a
        // list (#2005, #781); a read that succeeds drops it.
        private var lastRead: List<MessageSummary>? = null

        // Main thread only: the pages [lastRead] holds (#3115 review), put back with it, so the pages count stays
        // with the messages they read and a later visit never pages past [CONVERSATION_MAX_PAGES]. [next] and
        // [unreadLeftOut] are left as they were until a read sets them.
        private var lastOlder = OlderMessages()

        // Where the last read's (or page's) whole run from the newest down ends (#2931): a message after it by
        // arrival that wasn't shown arrived; one before it was taken in from the older end. Null when nothing was
        // left out.
        private var next: ArrivalKey? = null

        // The last read left unread messages out (#2905 self-review): an unseen unread one from before [next]
        // may be one of those, not one that came back.
        private var unreadLeftOut = false

        private val _older = MutableStateFlow(OlderMessages())

        /** The messages the reads left out, and the pages of them read so far (#2931). */
        val older: StateFlow<OlderMessages> = _older.asStateFlow()

        private var paging: Job? = null

        private val _confirmForGood = MutableStateFlow<MessageSummary?>(null)

        /**
         * A Delete that would delete [MessageSummary] for good (it is in Trash), waiting for the user's yes (#1383,
         * as in the reader, #1068); null when nothing is asked. Nothing is deleted until [confirmDeleteForGood].
         */
        val confirmForGood: StateFlow<MessageSummary?> = _confirmForGood.asStateFlow()

        // The messages a card's Archive or Delete is running for (#1383): a second tap on a message already leaving
        // does nothing, as in the reader (#1040 review). A Delete for good keeps it through its question and the
        // confirmed delete (#1383 review), so it is never asked about or deleted twice.
        private val acting = HashSet<Long>()

        private val _held = MutableStateFlow<Set<Long>>(emptySet())

        /**
         * The messages whose row stays swiped away (#1383 review): from the start of an Archive or Delete, through a
         * "Delete for good?" question and the confirmed delete, and for [SWIPE_REMOVE_TIMEOUT_MS] after it applied,
         * while the next read drops the row. A refusal, a No or a close lets it go at once, so the row comes back.
         */
        val held: StateFlow<Set<Long>> = _held.asStateFlow()

        // Main thread only: the copy (id, folder) each expanded card followed its message to after a move (#748), by
        // the original's id, so a swipe on its header acts on the copy, as the card's buttons do (#1383 review).
        private val follows = HashMap<Long, Pair<Long, Long>>()

        // Main thread only: the copies cards followed that no read has listed yet (#2905 self-review). Kept first in
        // a read at the cap until one lists them: a follow goes once the original's row leaves, which may be before.
        private val unlistedCopies = HashSet<Long>()

        // Main thread only: the rows each held message keeps away, by its id: its own and, for a copy a card followed
        // it to, the original's row the swipe was on. Each hold has its own number: a second action on the same message
        // while the first one's row waits to drop is never let go by the first (#1612 self-review).
        private val holds = HashMap<Long, Pair<Set<Long>, Long>>()
        private var holdNumber = 0L

        // Main thread only: the expanded cards composed now. A rotation keeps them, so it never reads them again.
        private val cardsOn = HashSet<Long>()

        // Main thread only: the cards that were on when the screen was torn down for a rotation, until the new
        // composition has had its first frame. A card composed in that frame is the same card (no read again); one
        // that wasn't composed in it left the screen, so it reads again when it comes back (#1869).
        private val keptOver = HashSet<Long>()

        // Main thread only: how each card torn down for a rotation leaves for good, run if it isn't put up again.
        private val leaveForGood = HashMap<Long, (open: Set<Long>) -> Unit>()

        init {
            // Through `reload`, so a newer read cancels the first one too (#987).
            reload()
            viewModelScope.launch {
                // The newest read wins: an older one finishing later can't overwrite it (#798 review).
                core.events.collect { if (it is CoreEvent.MessagesChanged) reload() }
            }
        }

        /** What is left of [offer]'s Undo window now, on the monotonic clock; 0 when it has passed (#656). */
        fun undoTimeLeft(offer: UndoOffer): Long = timeLeftOf(offer.offeredAt, clock.now(), UNDO_WINDOW_MS)

        /**
         * The screen is (again) on show: swipes completing now offer Undo here. After a close, the conversation opens
         * as on its first time (#1383 review): read again, with the newest and every unread message expanded and no
         * fold opened. Back from a message opened over it, nothing closed, so what the user expanded stays.
         */
        fun shown() {
            val reopened = closed
            // Before the read: one that answers at once must already see this visit open, or it never counts (#1846).
            closed = false
            if (reopened) {
                expandedAtOpen = false
                _revealedFolds.value = emptySet()
                // Nothing shown until that read: the screen opens at its first expanded message.
                // Only a non-empty list is put back after a failed reread: an empty one would show a blank
                // screen with no error and no Try again.
                lastRead = _messages.value?.takeIf { it.isNotEmpty() }
                lastOlder = _older.value.copy(loading = false, failed = false)
                _messages.value = null
                // The pages read go with the visit (#2931): the next one starts at the newest again.
                paging?.cancel()
                _older.value = OlderMessages()
                _loadFailed.value = false
                reload()
            }
        }

        /**
         * The conversation really closed (Back, another folder or account, or emptied): its Undo goes to the list
         * now, for the time left, and a swipe still in flight hands its Undo (or its refusal) over when it
         * completes (#815). Reopening never shows the same offer again.
         */
        fun close() {
            closed = true
            closes++
            // A later visit opens at its own place (#2958).
            _cardToShow.value = null
            // A save still waiting for its card says it can't, rather than ask for the screen lock in a later visit.
            cardWaits.toList().forEach { it.cancel() }
            paging?.cancel()
            _older.update { it.copy(loading = false) }
            cardsOn.clear()
            rotationSettled()
            _readThisVisit.value = false
            // The question goes with the screen: it never pops up at a later open (#1383, as #1088 in the reader).
            cancelDeleteForGood()
            val left = _undo.value
            left.offer?.let { offer ->
                if (undoTimeLeft(offer) > 0) handOff.handToList(offer, left.offerAccount)
                offerDone(offer)
            }
        }

        /**
         * Takes [handed] when its message is one of this conversation's and no other screen took it first. It
         * then becomes this conversation's offer, unless a newer one is on offer, and goes on to the list if the
         * conversation closes within its window. A closed conversation takes nothing: what it handed is the
         * list's. Another conversation's offer (handed when it closed) and its late notices are left for the list.
         */
        fun takeHanded(handed: HandedUndo) {
            if (closed || handed.offer.messageId !in seen || !handOff.taken(handed)) return
            _undo.update {
                val current = it.offer
                if (current == null || current.offeredAt <= handed.offer.offeredAt) {
                    it.copy(offer = handed.offer, offerAccount = handed.accountId)
                } else {
                    it
                }
            }
        }

        /** The screen has shown [offer], or handed it to the list. */
        fun offerDone(offer: UndoOffer) = _undo.update { if (it.offer == offer) it.copy(offer = null) else it }

        /**
         * The snackbar's Undo for [offer], run once however often it's asked: the tap's click asks first, so a
         * rotation in the same frame can't lose it, and the snackbar's coroutine asks again when not cancelled
         * (#1135). [offer] is no longer offered, so the screen after a rotation doesn't show it again.
         */
        fun undoOnce(offer: UndoOffer) {
            if (!undone.add(offer)) return
            offerDone(offer)
            val blocked = offer.blocked
            if (blocked == null) {
                undo(offer.messageId)
            } else {
                // The message is back, as in [undo]: its card must not wait out the hold's timer.
                undoBlocked(core, blocked, notices) { if (offer.messageId !in acting) release(offer.messageId) }
            }
        }

        /**
         * Runs [action] on [message] through the core, as a swipe in the list does. Move asks for a folder.
         * Archive leaves a message that is already archived alone and says so (#571).
         */
        fun swipe(
            swiped: MessageSummary,
            action: SwipeAction,
        ) {
            // The copy its card followed it to, if any (#1383 review): the original is gone.
            val message = follows[swiped.id]?.let { (id, folder) -> swiped.copy(id = id, folderId = folder) } ?: swiped
            when (action) {
                SwipeAction.MOVE -> startMove(message)
                // Through [acting], as the card's Archive and Delete: one action at a time per message.
                SwipeAction.ARCHIVE -> archiveInline(message)
                // Asks first for a message in Trash, as the reader and the list do (#1383, rule 72).
                SwipeAction.DELETE -> deleteInline(message)
                else -> {
                    val (coreAction, undoable) = swipeCoreAction(message, action) ?: return
                    run(message.id, message.accountId, coreAction, undoable, action)
                }
            }
        }

        /** The account's folders, read fresh each time so new, deleted or renamed folders count (#572 review). */
        private suspend fun foldersOf(accountId: Long): List<FolderSummary> = core.listFolders(accountId)

        private fun startMove(message: MessageSummary) {
            viewModelScope.launch {
                try {
                    // The conversation spans folders: offer the message's account's folders, except its own.
                    movingAccount = message.accountId
                    _moveTargets.value =
                        message.id to
                        foldersOf(message.accountId).filter { it.takesMoves && it.id != message.folderId }
                } catch (_: SyncFailure) {
                    notices.post(R.string.action_not_applied)
                }
            }
        }

        // Already in Archive (or Gmail's All Mail) is the core's to say (#579): runSwipeAction shows it.
        // Its row is held while it runs (#1383 review). The result is the core's call, not the wait after it.
        private fun archive(message: MessageSummary): Deferred<Boolean> {
            val held = hold(message.id)
            val archived =
                run(
                    message.id,
                    message.accountId,
                    MessageAction.Archive,
                    undoable = true,
                    swipe = SwipeAction.ARCHIVE,
                )
            viewModelScope.launch { letGo(message.id, archived.await(), held) }
            return archived
        }

        /** [id]'s card is composed: true when it wasn't already, so a card back after leaving reads again. */
        fun cardOn(id: Long): Boolean {
            val kept = keptOver.remove(id)
            leaveForGood -= id
            return cardsOn.add(id) && !kept
        }

        /**
         * The screen was torn down for a rotation or theme change: the cards on stay on while the new composition
         * puts its own up, but a card it doesn't put up this time is off, so it counts as back later (#1869).
         */
        fun cardsRotated() {
            keptOver += cardsOn
            cardsOn.clear()
        }

        /**
         * [id]'s card was torn down for a rotation, so its view model keeps what waits (a file or link to open, a
         * dialog). [leave] drops that, run by [rotationSettled] unless the card is put up again first (#3234 review).
         * It gets the ids of the message the reader shows, and outlives the activity, so it must not hold it.
         */
        fun cardKept(
            id: Long,
            leave: (open: Set<Long>) -> Unit,
        ) {
            leaveForGood[id] = leave
        }

        /**
         * The new composition's first frame is done, or a message covers the conversation: the cards not composed are
         * off for good (#1869), so nothing they had waiting opens by itself when they come back (#3234 review). [open]
         * is the message the reader shows, over the conversation or beside it.
         */
        fun rotationSettled(open: Set<Long> = emptySet()) {
            keptOver.clear()
            val left = leaveForGood.values.toList()
            leaveForGood.clear()
            left.forEach { it(open) }
        }

        /** [id]'s card left the screen for good (scrolled away, collapsed, closed), not for a rotation. */
        fun cardOff(id: Long) {
            cardsOn -= id
            keptOver -= id
            leaveForGood -= id
        }

        /** Holds [id]'s rows away; returns this hold's number, for [letGo]. */
        private fun hold(id: Long): Long {
            val rows = follows.filterValues { (copy, _) -> copy == id }.keys + id
            val number = ++holdNumber
            holds[id] = rows to number
            _held.update { it + rows }
            return number
        }

        /** Gives back [id]'s rows, if its hold is still [number] (any hold when null). */
        private fun release(
            id: Long,
            number: Long? = null,
        ) {
            val (rows, current) = holds[id] ?: return
            if (number != null && number != current) return
            holds.remove(id)
            _held.update { it - rows }
        }

        /**
         * The action on [id] is over: its row comes back now if nothing [applied], else once the next read has had
         * [SWIPE_REMOVE_TIMEOUT_MS] to drop it, as the list does for a delete for good (#882 review).
         */
        private suspend fun letGo(
            id: Long,
            applied: Boolean,
            // The hold this action took: by default the one [id] has now, taken before the wait.
            held: Long? = holds[id]?.second,
        ) {
            if (applied) delay(SWIPE_REMOVE_TIMEOUT_MS)
            release(id, held ?: return)
        }

        /**
         * Expands [id], or collapses it when it's expanded (#1383). A message the user collapsed never folds away
         * under their finger: it counts as revealed.
         */
        fun toggle(id: Long) {
            if (id in _expanded.value) _revealedFolds.update { it + id }
            _expanded.update { if (id in it) it - id else it + id }
        }

        /**
         * Opens a fold into its rows (#1383). Kept by every message in it, not by the fold's first one, so an expand
         * or collapse that changes where the runs start never folds rows the user opened.
         */
        fun revealFold(ids: Collection<Long>) = _revealedFolds.update { it + ids }

        /**
         * An expanded message's card followed [from] to the copy [to], in [folder], after a move (#748): the copy stays
         * expanded when the next read lists it, although it's read and not the newest, and a swipe on the original's
         * row acts on the copy (#1383 review).
         */
        fun followed(
            from: Long,
            to: Long,
            folder: Long,
        ) {
            _expanded.update { it + to }
            seen += to
            follows[from] = to to folder
            unlistedCopies += to
        }

        /** Archive on an expanded message (#1383): the swipe's path, so the Undo is this conversation's. */
        fun archiveInline(message: MessageSummary) {
            if (!acting.add(message.id)) return
            archive(message).invokeOnCompletion { acting -= message.id }
        }

        /** Move on an expanded message (#1383): the Move swipe's folder picker. */
        fun moveInline(message: MessageSummary) = startMove(message)

        /**
         * Delete on an expanded message or by a swipe (#1383). The core is asked first whether it would be for good,
         * as the reader does (#1068): a conversation spans folders, so one of its messages may be in Trash, where
         * nothing could undo it. That one waits in [confirmForGood]; any other is deleted with Undo.
         */
        fun deleteInline(message: MessageSummary) {
            // Already leaving: its row is held while that runs (#1383 review), so a second swipe hangs on nothing.
            if (!acting.add(message.id)) return
            hold(message.id)
            _undo.update { it.copy(inFlight = it.inFlight + 1) }
            var asked = false
            val openAt = closes
            viewModelScope
                .launch {
                    val forGood = deletesForGood(message)
                    _undo.update { it.copy(inFlight = it.inFlight - 1) }
                    when {
                        forGood == null -> {
                            notApplied(message)
                            letGo(message.id, applied = false)
                        }
                        // Closed while the core was asked, even if opened again since: nothing deleted, and no
                        // question at a later open (#1088, #2006).
                        forGood && closes != openAt -> letGo(message.id, applied = false)
                        // Still acting and held: the question and then the confirmed delete let go (#1383 review).
                        forGood -> {
                            asked = true
                            // One question at a time: an older one still open counts as a No.
                            cancelDeleteForGood()
                            _confirmForGood.value = message
                        }
                        // Runs even once closed: its Undo reaches the list (#815).
                        else -> {
                            val applied =
                                run(
                                    message.id,
                                    message.accountId,
                                    MessageAction.Delete,
                                    undoable = true,
                                    SwipeAction.DELETE,
                                ).await()
                            acting -= message.id
                            letGo(message.id, applied)
                        }
                    }
                }.invokeOnCompletion { if (!asked) acting -= message.id }
        }

        /** The core couldn't say: on the screen, or on the list once closed, as for a refused swipe (#815). */
        private fun notApplied(message: MessageSummary) {
            if (closed) {
                handOff.notice(R.string.action_not_applied, message.accountId, clock.now())
            } else {
                notices.post(R.string.action_not_applied)
            }
        }

        /** Whether deleting [message] now would be for good (it's in Trash), or null if the core couldn't say. */
        private suspend fun deletesForGood(message: MessageSummary): Boolean? =
            try {
                core.countDeletedForGood(BulkSelection(listOf(message.id), message.folderId, emptyList())) > 0
            } catch (_: ActionFailure) {
                null
            }

        /**
         * The user confirmed "Delete this message for good?" (#1383). Asked again first, as the reader does (#1088
         * self-review): one a sync moved out of Trash meanwhile is deleted with Undo.
         */
        fun confirmDeleteForGood() {
            val message = _confirmForGood.value ?: return
            // The question closes; the message stays acting and its row held until the delete is over (#1383 review).
            _confirmForGood.value = null
            _undo.update { it.copy(inFlight = it.inFlight + 1) }
            viewModelScope
                .launch {
                    val forGood = deletesForGood(message)
                    _undo.update { it.copy(inFlight = it.inFlight - 1) }
                    val applied =
                        if (forGood == null) {
                            notApplied(message)
                            false
                        } else {
                            run(
                                message.id,
                                message.accountId,
                                MessageAction.Delete,
                                undoable = !forGood,
                                SwipeAction.DELETE,
                            ).await()
                        }
                    acting -= message.id
                    letGo(message.id, applied)
                }.invokeOnCompletion { acting -= message.id }
        }

        /** "Delete this message for good?" was dismissed: the message stays, and its row comes back (#1383). */
        fun cancelDeleteForGood() {
            val message = _confirmForGood.value ?: return
            _confirmForGood.value = null
            acting -= message.id
            release(message.id)
        }

        /** The Move swipe, once a folder is picked. */
        fun move(folderId: Long) {
            val messageId = _moveTargets.value?.first ?: return
            _moveTargets.value = null
            run(
                messageId,
                movingAccount,
                MessageAction.Move(folderId),
                undoable = false,
                swipe = SwipeAction.MOVE,
            )
        }

        /** The Move dialog was closed without a pick. */
        fun cancelMove() {
            _moveTargets.value = null
        }

        /** The snackbar's Undo. */
        fun undo(messageId: Long) {
            viewModelScope.launch {
                val undone =
                    try {
                        core.undoAction(messageId)
                    } catch (_: ActionFailure) {
                        false
                    }
                if (undone) {
                    // The message is back: its card must not wait out the hold's timer (#1870 review). Not while
                    // a newer action on it runs: that one holds the card and lets go itself.
                    if (messageId !in acting) release(messageId)
                } else {
                    notices.post(R.string.swipe_undo_too_late)
                }
            }
        }

        private fun run(
            messageId: Long,
            accountId: Long,
            action: MessageAction,
            undoable: Boolean,
            swipe: SwipeAction,
        ): Deferred<Boolean> {
            _undo.update { it.copy(inFlight = it.inFlight + 1) }
            // Whether the core applied it. A launch, not an async: a failure no caller awaits still surfaces.
            val applied = CompletableDeferred<Boolean>()
            viewModelScope.launch {
                // Whatever ends it (a throw, a cancel), its caller hears "not applied", so it stops acting and lets
                // its row go (#1612 self-review); a no-op once completed.
                try {
                    applied.complete(runAction(messageId, accountId, action, undoable, swipe))
                } finally {
                    applied.complete(false)
                }
            }
            return applied
        }

        /** Runs [run]'s action: whether the core applied it. */
        private suspend fun runAction(
            messageId: Long,
            accountId: Long,
            action: MessageAction,
            undoable: Boolean,
            swipe: SwipeAction,
        ): Boolean {
            // Before the call, where the core's hold starts (#679 review), on the monotonic clock.
            val offeredAt = clock.now()
            val refused =
                try {
                    runSwipeAction(core, messageId, action, undoable)
                } catch (e: Throwable) {
                    // A cancel or an unexpected failure: nothing waits for the core any more (#1612 review).
                    _undo.update { it.copy(inFlight = it.inFlight - 1) }
                    throw e
                }
            if (closed) {
                // The screen has gone: the list hears about it, within the Undo window only (#815).
                _undo.update { it.copy(inFlight = it.inFlight - 1) }
                if (refused != null) {
                    handOff.notice(refused, accountId, clock.now())
                } else if (undoable) {
                    val offer = UndoOffer(messageId, swipe, offeredAt)
                    if (undoTimeLeft(offer) > 0) handOff.handToList(offer, accountId)
                }
                return refused == null
            }
            _undo.update {
                it.copy(
                    inFlight = it.inFlight - 1,
                    offer = if (refused == null && undoable) UndoOffer(messageId, swipe, offeredAt) else it.offer,
                    offerAccount = if (refused == null && undoable) accountId else it.offerAccount,
                )
            }
            if (refused != null) notices.post(refused)
            return refused == null
        }

        /**
         * Reads the conversation. A failed read never looks empty (#781): an empty conversation closes, so a
         * passing failure (the database busy with a sync) sent the user back to the list. The messages already
         * shown stay, the failure is said, and the next change reads again.
         */
        private suspend fun load() {
            val at = closes
            try {
                // What it shows stays in a read at the cap once read (#2905): older ones come in unread only. With
                // the copies its cards followed after a move, which the last read hasn't listed yet.
                val before = _messages.value.orEmpty()
                val followed = follows.values.map { it.first } + unlistedCopies
                val keep = conversationKeep(before.map { it.id }, followed, _expanded.value)
                val result = core.readConversation(threadId, originFolderId, keep)
                val read = result.messages
                // Before the messages, so the screen never shows them with nothing expanded (#1383).
                if (!expandedAtOpen) {
                    expandedAtOpen = true
                    _expanded.value = initialExpanded(read)
                } else {
                    val newest = read.lastOrNull()?.id
                    // A read that left messages out (#2905, #2935) refills from the older end when one leaves:
                    // those were never shown, but didn't arrive. The core keeps the newest by arrival, not by the
                    // date the list is in, so a message that arrived after the last read's [next] counts. An
                    // unread one from before it counts too, unless the last read left unread ones out: it would
                    // have been read with the older unread ones, so it came back (moved back by another client,
                    // which keeps its arrival time).
                    val floor = next
                    val full = unreadLeftOut
                    val arrived =
                        read.filter {
                            it.id !in seen &&
                                (!it.isSeen || it.id == newest) &&
                                (floor == null || arrivedAfter(it, floor) || (!it.isSeen && !full))
                        }
                    if (arrived.isNotEmpty()) _expanded.update { it + arrived.map { m -> m.id } }
                }
                next = result.next
                unreadLeftOut = result.leftOut > 0u && unreadCut(read)
                _older.update { it.copy(leftOut = result.leftOut.toInt()) }
                read.forEach { seen += it.id }
                // A follow matters while the original's row is listed; once a read drops it, nothing can swipe it.
                val listed = read.mapTo(HashSet()) { it.id }
                follows.keys.retainAll(listed)
                unlistedCopies.removeAll(listed)
                _messages.value = read
                lastRead = null
                // After the messages, so a frame never sees this visit's flag with the last visit's list.
                if (at == closes && !closed) _readThisVisit.value = true
                _loadFailed.value = false
            } catch (e: SyncFailure) {
                // Said once per run of failures, not once per read while a sync keeps the database busy, so the
                // notices never queue up ahead of an Undo (#798 review).
                if (!_loadFailed.value) {
                    notices.post(if (e is SyncFailure.Failed) errorText(e.kind) else R.string.sync_error_storage)
                }
                _loadFailed.value = true
                // A reopen whose reread failed: the list from before the close, expanded as a first open would,
                // never an error screen over messages the user had (#2005). Not this visit's read (#1846).
                val before = lastRead
                if (_messages.value == null && before != null) {
                    expandedAtOpen = true
                    _expanded.value = initialExpanded(before)
                    // Rows acted on before the close may show again until the next read: it is the list the
                    // user last saw, and the next change reads again.
                    _messages.value = before
                    _older.value = lastOlder
                    lastRead = null
                }
            }
        }

        /** Try again after a failed first read (#798 review). */
        fun retryLoad() = reload()

        /**
         * "Show older messages" (#2931): reads the next page of the messages left out, older than the ones shown,
         * into the list. Once [CONVERSATION_MAX_PAGES] are read, no more: the row says how many are left. The page
         * goes into the list as it is then, not as it was when the page started: a read may have changed it
         * meanwhile. Then it reads again, keeping the page's messages, for the exact count and place of the rest.
         */
        fun loadOlder() {
            val state = _older.value
            val before = next ?: return
            if (state.loading || state.leftOut == 0 || state.pages >= CONVERSATION_MAX_PAGES) return
            val at = closes
            _older.value = state.copy(loading = true, failed = false)
            paging =
                viewModelScope.launch {
                    try {
                        val asked = _messages.value.orEmpty().map { it.id }
                        val page = core.listOlderThreadMessages(threadId, originFolderId, before, asked)
                        if (at != closes) return@launch
                        page.messages.forEach { seen += it.id }
                        // Opened as the first read opens them: the unread ones with their body (#2923).
                        val unread = page.messages.filter { !it.isSeen }.map { it.id }
                        if (unread.isNotEmpty()) _expanded.update { it + unread }
                        val shown = _messages.value.orEmpty()
                        _messages.value = (shown + page.messages).distinctBy { it.id }.sortedWith(BY_DATE)
                        next = page.next
                        _older.update {
                            it.copy(leftOut = page.leftOut.toInt(), pages = it.pages + 1, loading = false)
                        }
                        // A read that ran meanwhile, finished or not, didn't keep the page's messages.
                        reload()
                    } catch (e: SyncFailure) {
                        _older.update { it.copy(loading = false, failed = true) }
                    }
                }
        }

        private fun reload() {
            loading?.cancel()
            loading = viewModelScope.launch { load() }
        }
    }

/**
 * Swipes in a conversation still waiting for the core, and the Undo to offer: only the newest, made at its
 * own `offeredAt` (#656).
 */
data class SwipeUndo(
    val inFlight: Int = 0,
    val offer: UndoOffer? = null,
    /** The account of [offer]'s message, for the list it may be handed to (#839). */
    val offerAccount: Long = 0,
)

@Composable
fun ConversationScreen(
    threadId: Long,
    title: String,
    onBack: () -> Unit,
    /**
     * The folder whose conversation row opened it (#2150): from Trash or Spam it shows that folder's messages, as
     * the row counted them. Null from the Unified Inbox.
     */
    originFolderId: Long? = null,
    /** Opens message [Long] in the full reader: "Open message" on an expanded message (#1383). */
    onOpenMessage: (Long) -> Unit,
    /** Reply, Reply all or Forward on an expanded message (#1383), as the reader builds it. */
    onReply: (ReplyRequest) -> Unit = {},
    /** Opens Compose from a mail link in an expanded message (#2359), with that message's account. */
    onComposeTo: (ComposePrefill) -> Unit = {},
    /** The message ids shown, in order, for "After deleting or moving" (M4-15). */
    onShownMessages: (List<Long>) -> Unit = {},
    /**
     * Whether leaving now closes the conversation (Back, another folder or account, the whole mailbox screen
     * going), rather than a message opening over it in single pane (#800). The caller says "covered" only while
     * a message is open over it. Only a close hands the Undo to the list; under a message the offer
     * stays here and shows again, for the time left, when the conversation comes back.
     */
    closing: () -> Boolean = { true },
    /** The message open in the other pane, marked in the list (#1450): by its ids; none in one pane. */
    openMessageIds: Set<Long> = emptySet(),
    viewModel: ConversationViewModel =
        hiltViewModel<ConversationViewModel, ConversationViewModel.Factory>(
            // By origin too: the same conversation opened from another folder shows other messages (#2150).
            key = if (originFolderId == null) "thread-$threadId" else "thread-$threadId-in-$originFolderId",
            creationCallback = { factory -> factory.create(threadId, originFolderId) },
        ),
    /**
     * What an expanded message shows under its header (#1383). Null for its body and actions from its own
     * [MessageViewModel]; tests, which have no Hilt, put something else there.
     */
    expandedBody: (@Composable ExpandedCardScope.(MessageSummary) -> Unit)? = null,
) {
    val messages by viewModel.messages.collectAsStateWithLifecycle()
    val list = messages
    val undo by viewModel.undo.collectAsStateWithLifecycle()
    // Whether [list] was read during this visit: a reopen's first frame still holds the last visit's (#1846).
    val current by viewModel.readThisVisit.collectAsStateWithLifecycle()
    // A conversation that became empty (all moved away) closes, once its swipes are done; an Undo still on
    // offer goes to the list rather than being lost with the screen (#571). Only by a read of this visit (#1846).
    LaunchedEffect(list, current, undo.inFlight) {
        if (current && list != null && list.isEmpty() && undo.inFlight == 0) {
            NavLog.event("conversation $threadId closes: empty after its swipes")
            viewModel.close()
            onBack()
        }
    }
    val shown by rememberUpdatedState(onShownMessages)
    LaunchedEffect(list, current) { if (current) list?.let { messages -> shown(messages.map { it.id }) } }
    val snackbar = remember { SnackbarHostState() }
    val resources = LocalResources.current
    // Held until shown, and shown again by the next screen if a rotation cuts one short (#1149).
    CollectPending(viewModel.notices) { snackbar.showSnackbar(resources.getString(it)) }
    // One save-as picker for every card, so a result after a process death that left its card collapsed still
    // saves, or says it can't (#1871 review). The application's context: the copy may outlast this activity.
    val saveContext = LocalContext.current.applicationContext
    val saveAs =
        rememberSaveAs(
            viewModel.waitingSave,
            onUnclaimed = { uri -> viewModel.removeDocument(DocumentTarget(saveContext, uri)) },
        ) { pending, uri ->
            viewModel.saveAttachment(
                pending.messageId,
                pending.attachment,
                attachmentCacheDir(saveContext),
                DocumentTarget(saveContext, uri),
            )
        }
    // The newest offer only, for what is left of its own window: one left over from an earlier visit past
    // its window isn't shown (#572 review), and a same-frame Undo tap is never lost (#656, #679).
    LaunchedEffect(viewModel) {
        followUndoOffers(
            offers = viewModel.undo.map { it.offer }.distinctUntilChanged(),
            timeLeft = viewModel::undoTimeLeft,
            show = { offer, timeLeft -> showListUndo(snackbar, resources, offer, timeLeft) },
            // Once per offer: the tap's click may have undone it already (#1135).
            onUndo = viewModel::undoOnce,
            onDone = viewModel::offerDone,
            dismissShowing = snackbar::dismissShownUndo,
        )
    }
    // Closing (Back, another folder): an Undo still on offer goes to the list (#572 review). A message opened
    // over it keeps the offer here, shown again for the time left on return (#800).
    // The ViewModel decides, through state that outlives this screen: an offer now, or one still in flight
    // when its swipe completes (#815).
    // What a message opened from here hands over (#1369): taken once the messages are read, so the thread is known.
    LaunchedEffect(viewModel, list != null) {
        viewModel.handedOffers.collect { handed -> if (handed != null) viewModel.takeHanded(handed) }
    }
    val isClosing by rememberUpdatedState(closing)
    val screenActivity = LocalActivity.current
    DisposableEffect(viewModel) {
        viewModel.shown()
        // A rotation or theme change is no close: the expanded cards, folds and scroll stay (#1383 QA).
        onDispose {
            if (screenActivity?.isChangingConfigurations == true) {
                viewModel.cardsRotated()
            } else if (isClosing()) {
                viewModel.close()
            }
        }
    }
    // The cards of the new composition are up after its first frame; the ones left over from before a rotation are
    // not on screen, so they read again when they come back (#1869).
    LaunchedEffect(viewModel, list != null) {
        // Not before the messages are there: cards composed after the first frame of a screen still loading are the
        // same cards (#1869 self-review). Two frames, for the lazy list that lays its cards out in the first.
        if (list != null) {
            withFrameNanos { }
            withFrameNanos { }
            viewModel.rotationSettled(open = openMessageIds)
        }
    }
    val moveTargets by viewModel.moveTargets.collectAsStateWithLifecycle()
    moveTargets?.let { (_, folders) ->
        MoveDialog(folders = folders, onPick = viewModel::move, onDismiss = viewModel::cancelMove)
    }
    // A Delete of a message in Trash asks first (#1383, as the reader does, #1068).
    val confirmForGood by viewModel.confirmForGood.collectAsStateWithLifecycle()
    if (confirmForGood != null) {
        DeleteThisForGoodDialog(onConfirm = viewModel::confirmDeleteForGood, onDismiss = viewModel::cancelDeleteForGood)
    }
    val swipes by viewModel.swipes.collectAsStateWithLifecycle()
    val loadFailed by viewModel.loadFailed.collectAsStateWithLifecycle()
    val expanded by viewModel.expanded.collectAsStateWithLifecycle()
    val revealedFolds by viewModel.revealedFolds.collectAsStateWithLifecycle()
    val held by viewModel.held.collectAsStateWithLifecycle()
    val older by viewModel.older.collectAsStateWithLifecycle()
    val cardToShow by viewModel.cardToShow.collectAsStateWithLifecycle()
    // The cards' view models live as long as this opening of the conversation, not the Activity (#1383 review):
    // cleared when it leaves (closed, or covered by a message in one pane), kept across a rotation. Keyed by the
    // conversation, so another one never shares them. Tests have no store and put their own body in.
    val cards =
        if (expandedBody == null && LocalViewModelStoreOwner.current != null) {
            key(threadId) { rememberViewModelStoreOwner() }
        } else {
            null
        }
    val body: @Composable ExpandedCardScope.(MessageSummary) -> Unit =
        expandedBody ?: { message ->
            ExpandedMessageBody(
                message = message,
                shown = this.shown,
                visible = this.visible,
                onLaidOut = this.onLaidOut,
                snackbar = snackbar,
                onReply = onReply,
                onComposeTo = onComposeTo,
                onOpenMessage = onOpenMessage,
                conversation = viewModel,
                store = cards ?: checkNotNull(LocalViewModelStoreOwner.current),
                saveAs = saveAs,
            )
        }
    ConversationContent(
        title = title,
        messages = list,
        loadFailed = loadFailed,
        onRetry = viewModel::retryLoad,
        onBack = onBack,
        expanded = expanded,
        revealedFolds = revealedFolds,
        onToggle = viewModel::toggle,
        onRevealFold = viewModel::revealFold,
        expandedBody = body,
        // No swipe until the settings are read (#696).
        swipe =
            SwipeHandlers(
                right = swipes?.first ?: SwipeAction.NONE,
                left = swipes?.second ?: SwipeAction.NONE,
                onSwipe = viewModel::swipe,
            ),
        held = held,
        snackbar = snackbar,
        onUndoTapped = { if (it is UndoOffer) viewModel.undoOnce(it) },
        openMessageIds = openMessageIds,
        older = older,
        onShowOlder = viewModel::loadOlder,
        cardToShow = cardToShow,
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ConversationContent(
    title: String,
    messages: List<MessageSummary>?,
    onBack: () -> Unit,
    /** The messages shown with their body (#1383); the others are collapsed rows or folds. */
    expanded: Set<Long> = emptySet(),
    /** The messages whose fold was opened, or that the user collapsed: never folded (#1383). */
    revealedFolds: Set<Long> = emptySet(),
    /** A tap on a collapsed row or an expanded header (#1383). */
    onToggle: (Long) -> Unit = {},
    /** A tap on a fold, with the messages in it (#1383). */
    onRevealFold: (List<Long>) -> Unit = {},
    /** An expanded message's body and actions, under its header (#1383). */
    expandedBody: @Composable ExpandedCardScope.(MessageSummary) -> Unit = {},
    /** Swipes on the messages, as in the list (#552). */
    swipe: SwipeHandlers = SwipeHandlers(),
    /**
     * The messages whose row stays swiped away: an Archive or Delete still running, a "Delete for good?" question
     * open, or a confirmed delete not yet dropped by the next read (#1383 review).
     */
    held: Set<Long> = emptySet(),
    snackbar: SnackbarHostState = remember { SnackbarHostState() },
    /** An Undo tapped, told at the click so a rotation in the same frame can't lose it (#1135). */
    onUndoTapped: (offer: Any) -> Unit = {},
    /** The first read failed (#798 review): said with Try again instead of loading forever. */
    loadFailed: Boolean = false,
    onRetry: () -> Unit = {},
    /** The message open in the other pane, marked in the list (#1450): by its ids; none in one pane. */
    openMessageIds: Set<Long> = emptySet(),
    /** The messages the reads left out (#2935, #2931): a row above the oldest shown says how many. */
    older: OlderMessages = OlderMessages(),
    /** "Show older messages" tapped (#2931). */
    onShowOlder: () -> Unit = {},
    /** The message whose card a save-as result waits for, brought on screen (#2958); else null. */
    cardToShow: Long? = null,
) {
    val locale = LocalConfiguration.current.locales[0]
    val now by currentMinute()
    val holding by rememberUpdatedState(held)
    Scaffold(
        snackbarHost = { UndoSnackbarHost(snackbar, onUndoTapped) },
        topBar = {
            Column {
                MailcraneTopBar(
                    title = { Text(title, maxLines = 1, overflow = TextOverflow.Ellipsis) },
                    navigationIcon = {
                        IconButton(onClick = onBack) {
                            Icon(
                                painter = painterResource(R.drawable.ic_mc_back),
                                contentDescription = stringResource(R.string.thread_back),
                            )
                        }
                    },
                )
            }
        },
    ) { padding ->
        if (messages == null) {
            Box(Modifier.fillMaxSize().padding(padding), contentAlignment = Alignment.Center) {
                if (loadFailed) {
                    Column(horizontalAlignment = Alignment.CenterHorizontally) {
                        Text(stringResource(R.string.conversation_load_failed))
                        TextButton(onClick = onRetry) { Text(stringResource(R.string.message_list_retry)) }
                    }
                } else {
                    CircularProgressIndicator()
                }
            }
            return@Scaffold
        }
        val rows = remember(messages, expanded, revealedFolds) { conversationItems(messages, expanded, revealedFolds) }
        // Above the oldest shown, only when a read left messages out (#2935): a conversation of exactly 500 has none.
        val showOlder = older.leftOut > 0
        // The list's keys, the row of older messages first: the indexes the list scrolls to (#2931).
        val keys =
            remember(rows, showOlder) { listOfNotNull<Any>(OLDER_ROW.takeIf { showOlder }) + rows.map { it.key } }
        // Opens at the first expanded message: the newest, or the first unread (#1383). Saved, so a rotation keeps
        // where the user scrolled to.
        val listState =
            rememberSaveable(saver = LazyListState.Saver) {
                val first = rows.indexOfFirst { it is ConversationItem.Expanded }.coerceAtLeast(0)
                LazyListState(first + if (showOlder) 1 else 0)
            }
        // A held card has no height: the list goes back to where it was when the card does (#2870). By the held ids, a
        // message's key, not by the rows: a read may drop a held row for a while, and its anchor stays until the hold
        // ends (review of #2909).
        val heldKeys = remember(held) { held.mapTo(HashSet<Any>()) { it } }
        val currentHeldKeys by rememberUpdatedState(heldKeys)
        val currentKeys by rememberUpdatedState(keys)
        // Saved, so a rotation while a card is held keeps the place taken before it (#2914).
        val heldAnchor = rememberSaveable(saver = HeldAnchor.saver) { HeldAnchor() }
        LaunchedEffect(listState) {
            // The list's own scroll back to a held card's place, which is no user scroll (#2914). Main thread only.
            var restoring = false
            // Holds that ended while no screen watched them leave no place behind (self-review of #2914).
            heldAnchor.forgetAllBut(currentHeldKeys)
            launch {
                snapshotFlow {
                    listState.layoutInfo.visibleItemsInfo
                        .firstOrNull()
                        ?.let { it.key to listState.firstVisibleItemScrollOffset }
                }.collect { first ->
                    if (first != null) {
                        heldAnchor.seen(first.first, first.second, currentHeldKeys, listState.isScrollInProgress)
                    }
                }
            }
            launch {
                snapshotFlow { listState.isScrollInProgress }.collect {
                    if (it && !restoring) heldAnchor.userScrolled(currentHeldKeys)
                }
            }
            // Each hold gives its place back as it ends, not once every hold has (#2914). The ended holds come from
            // the anchor's own record, and it is asked again after each restore: this waits a frame or more, and
            // snapshotFlow drops a held set equal to the last one, so a hold that starts and ends meanwhile sends
            // nothing new (review of #2926).
            snapshotFlow { currentHeldKeys }.collect {
                while (heldAnchor.ended(currentHeldKeys).isNotEmpty()) {
                    // After the card has its height again, so the first visible item is the one that settled. A card
                    // held again in that frame keeps its hold (review of #2909).
                    withFrameNanos {}
                    val first =
                        listState.layoutInfo.visibleItemsInfo
                            .firstOrNull()
                            ?.let { it.key to listState.firstVisibleItemScrollOffset }
                    val stillHeld = currentHeldKeys
                    val left = heldAnchor.ended(stillHeld)
                    if (left.isEmpty()) break
                    val at = heldAnchor.release(left, stillHeld, currentKeys, first)
                    if (at != null) {
                        restoring = true
                        try {
                            listState.scrollToItem(at.first, at.second)
                            // The offset is in pixels of the layout it was taken in: after a rotation or a font change
                            // the card may be shorter, which would leave it above the screen; then its top goes to the
                            // top (#2914).
                            if (listState.firstVisibleItemIndex != at.first) listState.scrollToItem(at.first, 0)
                            withFrameNanos {}
                        } catch (e: CancellationException) {
                            // The user's own scroll took the list over: the effect goes on, and that scroll is theirs.
                            currentCoroutineContext().ensureActive()
                        } finally {
                            restoring = false
                        }
                        // A scroll the user started while the list was being put back was skipped above: count it now
                        // (self-review of #2914).
                        if (listState.isScrollInProgress) heldAnchor.userScrolled(currentHeldKeys)
                    }
                }
            }
        }
        // How far each expanded card on screen has its body's own height (#2225 QA, #2272), by key: pending while it
        // loads or its page isn't drawn, timed out once that took too long. A card that never says counts as laid out.
        val laidOut = remember { mutableStateMapOf<Any, LaidOut>() }
        // The items on screen enough to count as seen ([seenCards]). [seenBefore] is the last result, not state: the
        // result depends only on it and the layout, so computing it again gives the same set.
        val seenBefore = remember(listState) { arrayOf<Set<Any>>(emptySet()) }
        val onScreen by remember(listState) {
            derivedStateOf {
                val info = listState.layoutInfo
                seenCards(
                    info.visibleItemsInfo.map { ListSpot(it.key, it.offset, it.size) },
                    laidOut,
                    seenBefore[0],
                    info.viewportStartOffset,
                    info.viewportEndOffset,
                ).also { seenBefore[0] = it }
            }
        }
        // The items with any part on screen (#2220): their cards load, though only [onScreen] ones count as seen.
        // Never one only prefetched below (or above) the screen.
        val partlyVisible by remember(listState) {
            derivedStateOf {
                val info = listState.layoutInfo
                info.visibleItemsInfo
                    .filter { partlyOnScreen(it.offset, it.size, info.viewportStartOffset, info.viewportEndOffset) }
                    .mapTo(HashSet()) { it.key }
            }
        }
        // A save-as result waits for this message's card (#2958): scrolled to if it's off screen, where it isn't composed.
        // One on screen stays where it is, as after a rotation, whose first frame has no card yet, unless a card above it
        // still loads: that one could grow and push it off, which drops its save.
        LaunchedEffect(listState, cardToShow) {
            val key: Any = cardToShow ?: return@LaunchedEffect
            snapshotFlow { key in currentKeys && listState.layoutInfo.visibleItemsInfo.isNotEmpty() }.first { it }
            withFrameNanos {}
            while (
                key !in partlyVisible ||
                loadingAbove(key, listState.layoutInfo.visibleItemsInfo.map { it.key }, laidOut)
            ) {
                // The user's own scroll goes first.
                snapshotFlow { listState.isScrollInProgress }.first { !it }
                val index = currentKeys.indexOf(key)
                if (index < 0) break
                try {
                    listState.scrollToItem(index)
                    break
                } catch (e: CancellationException) {
                    // The user's scroll took the list over: tried again once it ends, unless the effect is over.
                    currentCoroutineContext().ensureActive()
                }
            }
        }
        // J and K in two panes step through the conversation: its list follows the open message (#2324), to the
        // fold that holds it while folded. Not the one open as the conversation opens: it starts at its first
        // expanded message, as above. By its index in the list, below the row of older messages when there is one
        // (#2931).
        FollowOpenRow(
            listState,
            openMessageIds,
            rows
                .indexOfFirst {
                    when (it) {
                        is ConversationItem.Collapsed -> it.message.id in openMessageIds
                        is ConversationItem.Expanded -> it.message.id in openMessageIds
                        is ConversationItem.Fold -> it.ids.any { id -> id in openMessageIds }
                    }
                }.takeIf { it >= 0 }
                ?.plus(if (showOlder) 1 else 0),
            followAtStart = false,
        )
        // TalkBack's swipe actions go on the row's own node (#1459), passed to [content] as a modifier.
        val swipeRow = @Composable {
            message: MessageSummary,
            onLeaving: (Boolean) -> Unit,
            content: @Composable (Modifier) -> Unit,
            ->
            SwipeableRow(
                right = swipe.right,
                left = swipe.left,
                a11yLabel = { swipeA11yLabel(it, message) },
                onSwipe = { swipe.onSwipe(message, it) },
                removesRow = ::conversationSwipeRemovesRow,
                keepAway = { message.id in holding },
                onLeaving = onLeaving,
            ) { actions -> content(Modifier.swipeActions(actions)) }
        }
        LazyColumn(
            Modifier.fillMaxSize().padding(padding).testTag("conversation"),
            state = listState,
            flingBehavior = tapThroughFling(),
        ) {
            if (showOlder) item(key = OLDER_ROW, contentType = OLDER_ROW) { OlderRow(older, onShowOlder) }
            items(rows, key = { it.key }, contentType = { it::class }) { item ->
                // A message that leaves the conversation (moved to Spam or Trash, archived) goes smoothly, and
                // the rows below close the gap, as in the list (#579, #341).
                // An expanded message being acted on (a swipe, a button or a delete question in flight) shows nothing
                // of itself, header and body, and its buttons leave the TalkBack tree (#1870). It stays composed, only
                // out of layout, so what the user opened in it (loaded images, details, the quote) is there when
                // Undo, a refusal or No brings it back.
                val away = item is ConversationItem.Expanded && item.message.id in holding
                Column(Modifier.animateItem().heldAway(away)) {
                    when (item) {
                        is ConversationItem.Collapsed ->
                            swipeRow(item.message, {}) { actions ->
                                CollapsedRow(
                                    item.message,
                                    now,
                                    locale,
                                    actions,
                                    current = item.message.id in openMessageIds,
                                ) { onToggle(item.message.id) }
                            }
                        is ConversationItem.Expanded -> {
                            // The swipe's release hides the body at once, as a button's hold does, instead of
                            // leaving it below the sliding header until the swipe settles (#1870 QA).
                            var leaving by remember(item.key) { mutableStateOf(false) }
                            // Only the header swipes: the body's wide HTML scrolls sideways (#1383).
                            swipeRow(item.message, { leaving = it }) { actions ->
                                ExpandedHeader(
                                    item.message,
                                    now,
                                    locale,
                                    actions,
                                    current = item.message.id in openMessageIds,
                                ) { onToggle(item.message.id) }
                            }
                            // Collapsed, scrolled away or held, it no longer holds the cards below (#2225 QA).
                            DisposableEffect(item.key) { onDispose { laidOut.remove(item.key) } }
                            // A swipe's release leaves the laid-out state alone: removing it would let the header
                            // alone count as seen, so [shown] is held back instead (#1870 review).
                            LaunchedEffect(away) { if (away) laidOut.remove(item.key) }
                            Column(Modifier.heldAway(leaving)) {
                                ExpandedCardScope(
                                    shown = item.key in onScreen && !leaving,
                                    visible = item.key in partlyVisible,
                                    onLaidOut = {
                                        if (away) {
                                            laidOut.remove(item.key)
                                        } else if (laidOut[item.key] != it) {
                                            laidOut[item.key] = it
                                        }
                                    },
                                ).expandedBody(item.message)
                            }
                        }
                        is ConversationItem.Fold -> FoldRow(item.count) { onRevealFold(item.ids) }
                    }
                    HorizontalDivider(
                        modifier = Modifier.padding(start = 24.dp),
                        color = MaterialTheme.colorScheme.outlineVariant,
                    )
                }
            }
        }
    }
}

/**
 * The messages the reads left out (#2935, #2931), above the oldest shown: "Show 700 older messages", which reads
 * the next page of them. Once [CONVERSATION_MAX_PAGES] are read it only says how many aren't shown, and does
 * nothing. A failed page says so and stays, to try again.
 */
@Composable
private fun OlderRow(
    older: OlderMessages,
    onShow: () -> Unit,
) {
    val count = older.leftOut
    val atCeiling = older.pages >= CONVERSATION_MAX_PAGES
    val tappable = !atCeiling && !older.loading
    Row(
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = 48.dp)
                .then(
                    if (tappable) {
                        Modifier.clickable(
                            onClickLabel = stringResource(R.string.conversation_show_older),
                            onClick = onShow,
                        )
                    } else {
                        Modifier
                    },
                ).padding(horizontal = 24.dp, vertical = 12.dp)
                .testTag(OLDER_ROW),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text =
                when {
                    atCeiling -> pluralStringResource(R.plurals.conversation_older_not_shown, count, count)
                    older.failed -> stringResource(R.string.conversation_older_failed)
                    else -> pluralStringResource(R.plurals.conversation_older_messages, count, count)
                },
            modifier = Modifier.weight(1f),
            style = MaterialTheme.typography.labelLarge,
            color = if (atCeiling) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.primary,
        )
        if (older.loading) CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
    }
}

/** Out of layout, drawing and the semantics tree while [away], still composed so its state is kept (#1870). */
private fun Modifier.heldAway(away: Boolean): Modifier =
    if (away) {
        layout { measurable, constraints ->
            measurable.measure(constraints)
            layout(0, 0) {}
        }
            // An HTML body is a real View, which an unplaced node doesn't hide: no alpha, no draw.
            .graphicsLayer { alpha = 0f }
            .clearAndSetSemantics {}
    } else {
        this
    }

/** A collapsed message (#1383): its list row, read as "Collapsed", whose tap expands it. */
@Composable
private fun CollapsedRow(
    message: MessageSummary,
    now: ZonedDateTime,
    locale: Locale,
    modifier: Modifier,
    /** Open in the other pane ("Open message"), marked as the list marks it (#1450). */
    current: Boolean = false,
    onExpand: () -> Unit,
) {
    val state = stringResource(R.string.conversation_collapsed)
    MessageRow(
        message = message,
        now = now,
        locale = locale,
        modifier =
            modifier
                .heightIn(min = 48.dp)
                .clickable(onClickLabel = stringResource(R.string.conversation_expand), onClick = onExpand)
                .semantics { stateDescription = state }
                .testTag(COLLAPSED_ROW),
        showAccount = false,
        // Inside a conversation each message shows its time too (#399).
        dateStyle = RowDateStyle.CONVERSATION,
        current = current,
    )
}

/** An expanded message's header (#1383): its sender and time, read as "Expanded", whose tap collapses it. */
@Composable
private fun ExpandedHeader(
    message: MessageSummary,
    now: ZonedDateTime,
    locale: Locale,
    modifier: Modifier,
    /** Open in the other pane ("Open message"), marked as the list marks its row (#1450). */
    current: Boolean = false,
    onCollapse: () -> Unit,
) {
    val resources = LocalResources.current
    val sender = senderLabel(message, resources)
    val is24Hour = DateFormat.is24HourFormat(LocalContext.current)
    val time =
        remember(message.date, now.toLocalDate(), now.zone, locale, is24Hour) {
            formatConversationDate(message.date, now, locale, is24Hour)
        }
    val state = stringResource(R.string.conversation_expanded)
    Row(
        modifier =
            modifier
                .fillMaxWidth()
                .heightIn(min = 48.dp)
                .clickable(onClickLabel = stringResource(R.string.conversation_collapse), onClick = onCollapse)
                .semantics(mergeDescendants = true) {
                    stateDescription = state
                    if (current) selected = true
                }.then(
                    if (current) {
                        Modifier
                            .background(MaterialTheme.colorScheme.surfaceContainerHighest)
                            .currentBar(MaterialTheme.colorScheme.primary)
                    } else {
                        Modifier
                    },
                ).padding(horizontal = 16.dp, vertical = 8.dp)
                .testTag(EXPANDED_HEADER),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        // Wraps at a large font rather than being cut off.
        Text(
            text = sender,
            modifier = Modifier.weight(1f),
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.Bold,
        )
        if (time.isNotEmpty()) {
            Text(
                text = time,
                modifier = Modifier.padding(start = 8.dp),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/** [count] collapsed messages as one row (#1383): "22 earlier messages", whose tap shows them as rows. */
@Composable
private fun FoldRow(
    count: Int,
    onShow: () -> Unit,
) {
    Box(
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = 48.dp)
                .clickable(onClickLabel = stringResource(R.string.conversation_show_earlier), onClick = onShow)
                .padding(horizontal = 24.dp, vertical = 12.dp)
                .testTag(FOLD_ROW),
        contentAlignment = Alignment.CenterStart,
    ) {
        Text(
            text = pluralStringResource(R.plurals.conversation_earlier_messages, count, count),
            style = MaterialTheme.typography.labelLarge,
            color = MaterialTheme.colorScheme.primary,
        )
    }
}

/**
 * An expanded message's body and actions (#1383), from its own [MessageViewModel], created only once this is
 * composed, so a body loads only for a message expanded and on screen. Its key is the conversation's, not the
 * reader's, so the reader opened from here has a view model of its own. It downloads a body not downloaded yet and
 * follows a moved message (#748), marks read as the setting says, and loads remote images for this message only.
 * Archive, Delete and Move go through [conversation], so their Undo is the conversation's, and act on the message
 * shown: the copy, once a move is followed.
 */
@Composable
private fun ExpandedMessageBody(
    message: MessageSummary,
    /** Whether enough of the card is on screen to count as seen (#1383 review). */
    shown: Boolean,
    /** Whether any part of the card is on screen (#2220): it loads then, but isn't marked read before [shown]. */
    visible: Boolean,
    /** Whether its body has its own height yet (#2225 QA), as [ExpandedCardScope.onLaidOut]. */
    onLaidOut: (LaidOut) -> Unit,
    snackbar: SnackbarHostState,
    onReply: (ReplyRequest) -> Unit,
    onComposeTo: (ComposePrefill) -> Unit,
    onOpenMessage: (Long) -> Unit,
    conversation: ConversationViewModel,
    /** The conversation's own view model store, cleared with it (#1383 review). */
    store: ViewModelStoreOwner,
    /** The conversation's save-as picker (#1871 review). */
    saveAs: (PendingSave) -> Unit,
) {
    LoadWhenVisible(shown = shown, visible = visible, onLaidOut = onLaidOut) { loadingHeight ->
        LoadedMessageBody(
            message,
            shown,
            visible,
            loadingHeight,
            onLaidOut,
            snackbar,
            onReply,
            onComposeTo,
            onOpenMessage,
            conversation,
            store,
            saveAs,
        )
    }
}

/**
 * Composes [content] (so the card's view model, and its read) once any part of the card is on screen (#2220): a card
 * whose header alone shows loads too, or it would show its progress line until scrolled. Before that, a card the list
 * only prefetched below the screen shows its progress line, so nothing off screen is read (#1383 review). Saved, so a
 * rotation shows the body at once. Being read isn't being seen: [content] marks read, and loads a trusted sender's
 * remote images, only once [shown] (#2225).
 */
@Composable
internal fun LoadWhenVisible(
    shown: Boolean,
    visible: Boolean,
    /** Told pending while the progress line shows in place of [content] (#2225 QA), as [ExpandedMessageCard] does. */
    onLaidOut: (LaidOut) -> Unit = {},
    content: @Composable (loadingHeight: Dp) -> Unit,
) {
    var opened by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(shown, visible) { if (shown || visible) opened = true }
    // Loading takes the screen's height, so the cards below a loading one are off screen and never load, nor count
    // as shown, before it has its real size (#1383 review, #2220).
    val screenHeight = LocalWindowInfo.current.containerSize.height
    val loadingHeight = with(LocalDensity.current) { screenHeight.toDp() }
    if (!opened && !shown && !visible) {
        ExpandedMessageCard(
            state = MessageState.Loading,
            onRetry = {},
            loadingHeight = loadingHeight,
            onLaidOut = onLaidOut,
        )
        return
    }
    content(loadingHeight)
}

/** [ExpandedMessageBody] once its card is on screen: its view model, read now, marked read once [shown] (#2220). */
@Composable
private fun LoadedMessageBody(
    message: MessageSummary,
    shown: Boolean,
    visible: Boolean,
    loadingHeight: Dp,
    onLaidOut: (LaidOut) -> Unit,
    snackbar: SnackbarHostState,
    onReply: (ReplyRequest) -> Unit,
    onComposeTo: (ComposePrefill) -> Unit,
    onOpenMessage: (Long) -> Unit,
    conversation: ConversationViewModel,
    store: ViewModelStoreOwner,
    saveAs: (PendingSave) -> Unit,
) {
    val viewModel =
        hiltViewModel<MessageViewModel, MessageViewModel.Factory>(
            viewModelStoreOwner = store,
            key = "message-${message.id}",
            // "On open" waits until the card is on screen enough (#2220, #1383 review).
            creationCallback = { factory -> factory.create(message.id, markWhenShown = true) },
        )
    val state by viewModel.state.collectAsStateWithLifecycle()
    // A failed card isn't seen, though it may stay on screen enough (#2311): seen once Try again loads it.
    val failed = state is MessageState.Failed
    LaunchedEffect(viewModel, shown, failed) { if (shown && !failed) viewModel.onShownEnough() }
    val context = LocalContext.current
    val resources = LocalResources.current
    // A failed card is never seen (#2311), so its error back on screen reads again as soon as it peeks in, as a
    // card's first read does (#2220): Try again needn't be tapped once the network is back. Its error row stays
    // until the body is there, so the list doesn't jump (#2311 review).
    CardOnAndOff(message.id, shown = shown || (failed && visible), conversation, viewModel)
    // "Mark as read: After 2 seconds" (M4-15): counts only while this message is on screen enough and the app is in
    // front, so collapsing it or scrolling it away sooner keeps it unread. The view model marks it once.
    val markReadMode by viewModel.markReadMode.collectAsStateWithLifecycle()
    val ready = state as? MessageState.Ready
    val readyId = ready?.message?.id
    val readyFolder = ready?.message?.folderId
    LaunchedEffect(readyId) {
        if (readyId != null && readyFolder != null && readyId != message.id) {
            conversation.followed(message.id, readyId, readyFolder)
        }
    }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(readyId, markReadMode, shown) {
        if (readyId != null && shown && markReadMode == MarkReadMode.AFTER_DELAY) {
            lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) { viewModel.markReadAfterDelay() }
        }
    }
    val composeTo by rememberUpdatedState(onComposeTo)
    CollectPending(viewModel.effects, once = { it.onlyOnce }) { effect ->
        // The card's own message's account (#2359): in the Unified Inbox each card may be another account's.
        cardEffect(
            effect,
            accountId = cardAccount(ready?.message?.accountId, message.accountId),
            context = context,
            resources = resources,
            notify = { snackbar.showSnackbar(it) },
            // Not cut short when the card scrolls away, as the next save's card may make it (#2958 review).
            notifyAttachment = conversation.notices::post,
            composeTo = composeTo,
        )
    }
    // The conversation's picker hands a result back to this card's view model while it is composed (#1871 review).
    val cardSave: CardSave =
        remember(viewModel) {
            val app = context.applicationContext
            { a, target -> viewModel.saveAttachment(a, attachmentCacheDir(app), target) }
        }
    val saveId = registerCardSave(conversation.cardSavers, message.id, readyId, cardSave)
    val attachments = rememberAttachmentHandlers(viewModel, save = { a -> saveAs(PendingSave(saveId, a)) })
    val linkPreview by viewModel.linkPreview.collectAsStateWithLifecycle()
    val copyFailedScope = rememberCoroutineScope()
    linkPreview?.let { preview ->
        LinkPreviewDialog(
            preview = preview,
            onOpen = viewModel::openPreviewedLink,
            onDismiss = viewModel::dismissLinkPreview,
            onCopyFailed = {
                copyFailedScope.launch { snackbar.showSnackbar(resources.getString(R.string.link_cant_copy)) }
            },
        )
    }
    // Per message, kept while it scrolls away, while it is held and across a rotation: the lazy list saves each item's
    // state, and a held card stays composed (#1870).
    var headerExpanded by rememberSaveable { mutableStateOf(false) }
    var quoteShown by rememberSaveable { mutableStateOf(false) }
    ExpandedMessageCard(
        state = state,
        loadingHeight = loadingHeight,
        onLaidOut = onLaidOut,
        onRetry = viewModel::load,
        headerExpanded = headerExpanded,
        onToggleHeader = { headerExpanded = !headerExpanded },
        quoteShown = quoteShown,
        onToggleQuote = { quoteShown = !quoteShown },
        onLoadRemoteImages = viewModel::loadRemoteImages,
        inlinePart = viewModel::inlinePart,
        onOpenLink = { viewModel.onLinkTapped(it.toString()) },
        onUnsnooze = viewModel::unsnooze,
        onOpenAttachment = attachments.open,
        onSaveAttachment = attachments.save,
        onUnlockBody = attachments.unlockBody,
        actions =
            CardActions(
                onReply = { ready, kind ->
                    onReply(ReplyRequest(ready.message.id, kind, quoteHeader(resources, ready.message, kind)))
                },
                // The message shown, which is the copy once a move is followed (#748).
                onArchive = { ready -> conversation.archiveInline(message.shownAs(ready)) },
                onDelete = { ready -> conversation.deleteInline(message.shownAs(ready)) },
                onMove = { ready -> conversation.moveInline(message.shownAs(ready)) },
                onOpen = { ready -> onOpenMessage(ready.message.id) },
                // The reader follows it again and offers its folder's Go to (#979).
                onOpenGone = { onOpenMessage(message.id) },
            ),
    )
}

/**
 * Registers [save], the Save as of row [id]'s card, in [savers] while it is composed, and returns the message a save
 * started there names (#2959): [shownId], the copy once the card followed a move (#748), else [id]. Registered under
 * both, so the name always finds its card.
 */
@Composable
internal fun registerCardSave(
    savers: CardSavers,
    id: Long,
    shownId: Long?,
    save: CardSave,
): Long {
    DisposableEffect(savers, id, shownId, save) {
        val ids = setOfNotNull(id, shownId)
        ids.forEach { savers.register(it, save) }
        onDispose { ids.forEach { savers.unregister(it, save) } }
    }
    return shownId ?: id
}

/**
 * The account a card's effects act for: the loaded message's own [detail] account, or the card's [summary] account while
 * it isn't loaded or when the detail has none (0: its folder is gone, #2370).
 */
internal fun cardAccount(
    detail: Long?,
    summary: Long,
): Long = detail?.takeIf { it > 0 } ?: summary

/**
 * What a conversation card does with its message's [effect] (#1383): what the full reader does, for each effect a card
 * can send. A mail link opens Compose from [accountId], the card's message's account (#2359). [notify] shows a
 * notice, the card's snackbar: a plain callback, so the tests write no Compose state outside a composition (#2370).
 * [notifyAttachment] posts an attachment's or the screen lock's notice, a string resource, to the conversation.
 */
internal suspend fun cardEffect(
    effect: MessageEffect,
    accountId: Long?,
    context: Context,
    resources: Resources,
    notify: suspend (String) -> Unit,
    notifyAttachment: (Int) -> Unit,
    composeTo: (ComposePrefill) -> Unit,
) {
    when (effect) {
        // A mail link opens Compose from the message's account, as in the reader (#1341).
        is MessageEffect.OpenLink ->
            followLink(
                effect.url,
                accountId,
                context,
                composeTo,
                cantOpen = { notify(resources.getString(R.string.link_cant_open)) },
            ) {
                notify(resources.getString(R.string.share_link_refused))
            }
        is MessageEffect.ActionRefused ->
            notify(resources.getString(actionRefusalText(effect.reason)))
        is MessageEffect.Unsubscribed ->
            notify(resources.unsubscribeNoticeText(effect.outcome, effect.hasOtherWay))
        is MessageEffect.OpenAttachment ->
            if (!openAttachment(context, effect.file, effect.mimeType)) {
                notify(resources.getString(R.string.attachment_cant_open))
            }
        MessageEffect.AttachmentCantOpen ->
            notify(resources.getString(R.string.attachment_cant_open))
        MessageEffect.AttachmentNeedsUnlock, MessageEffect.StillLocked, MessageEffect.ScreenLockMissing,
        MessageEffect.AttachmentKeysUnavailable, MessageEffect.UnlockBusy, MessageEffect.AttachmentSaved,
        is MessageEffect.AttachmentNotSaved,
        -> notifyAttachment(attachmentNoticeText(effect))
        // Unsubscribe, snooze's wake, share, print (#1407), "Always show images" (#555) and the reader's own
        // actions, Block sender (#3025) among them, are the full reader's: nothing here sends them.
        MessageEffect.Close, is MessageEffect.Left, is MessageEffect.ComposeUnsubscribe,
        is MessageEffect.OpenUnsubscribePage, is MessageEffect.Share, is MessageEffect.Print,
        MessageEffect.TrustFailed, is MessageEffect.BlockRefused,
        -> {}
    }
}

/** This conversation message as [ready] shows it: the copy where a move was followed to (#748). */
private fun MessageSummary.shownAs(ready: MessageState.Ready): MessageSummary =
    copy(id = ready.message.id, folderId = ready.message.folderId)

/** What an expanded message's action row does (#1383), each for the message as shown. */
internal class CardActions(
    val onReply: (MessageState.Ready, ReplyKind) -> Unit = { _, _ -> },
    val onArchive: (MessageState.Ready) -> Unit = {},
    val onDelete: (MessageState.Ready) -> Unit = {},
    val onMove: (MessageState.Ready) -> Unit = {},
    val onOpen: (MessageState.Ready) -> Unit = {},
    /** "Open message" on a card whose message is gone or moved: the reader says where it went (#979). */
    val onOpenGone: () -> Unit = {},
)

/** Where a conversation composes an expanded message's body (#1383). */
class ExpandedCardScope(
    /**
     * Whether enough of the card is on screen to count as seen (#1383 review): half of it, or half the screen for
     * one taller than that. A card the list only prefetched, or whose header alone peeks in, isn't.
     */
    val shown: Boolean,
    /**
     * Whether any part of the card is on screen (#2220), its header alone included: it loads then. A card the list
     * only prefetched isn't.
     */
    val visible: Boolean = shown,
    /**
     * Whether the card's body has its own height yet (#2225 QA, #2272): [LaidOut.PENDING] while it loads or its page
     * isn't drawn. Until then no card below it counts as [shown], since they may only seem on screen because it has no
     * height yet; [LaidOut.TIMED_OUT] once that took too long: the cards below count again, but it doesn't itself.
     * A body that never says counts as laid out.
     */
    val onLaidOut: (LaidOut) -> Unit = {},
)

/**
 * Back after leaving (scrolled back, expanded again, back from "Open message"), and once on screen enough: read again
 * as the reader does (#372 QA), which opens the inline images closed below again and marks read a message marked
 * unread since (#1383 review). Never for a rotation, and the body stays shown meanwhile, so nothing jumps. [cardOn]
 * says whether the card came on now (false after a rotation), and [onLeft] runs when it leaves the composition.
 *
 * The view model's first [onShown] only notes that it was shown (its `init` read the message), so it is made as soon
 * as the card is on, shown enough or not, before it can leave (#2220 review and self-review): a card loaded while only its header showed, then left
 * (which closes its inline images and decrypted copy), reads again when it comes back.
 */
@Composable
internal fun ReadAgainWhenBack(
    key: Any,
    shown: Boolean,
    firstShowDone: () -> Boolean,
    cardOn: () -> Boolean,
    onShown: () -> Unit,
    onLeft: () -> Unit,
) {
    var back by remember { mutableStateOf(false) }
    DisposableEffect(key) {
        val on = cardOn()
        // Here, not in the effect below, which runs a frame later: a card flung past could leave before it.
        if (firstShowDone()) back = on else onShown()
        onDispose(onLeft)
    }
    LaunchedEffect(back, shown) {
        if (back && shown) {
            back = false
            onShown()
        }
    }
}

/**
 * Tells [viewModel], the view model of message [id]'s card, and [conversation] when the card comes on ([shown] as in
 * [ReadAgainWhenBack]) and when it leaves ([cardLeft]). After a rotation that doesn't put the card up again (a message
 * covers the conversation in one pane), it has left for good after all: the view model outlives that, so it's told
 * then, and a file, link or dialog still waiting is dropped instead of opening by itself on Back (#3234 review).
 */
@Composable
internal fun CardOnAndOff(
    id: Long,
    shown: Boolean,
    conversation: ConversationViewModel,
    viewModel: MessageViewModel,
) {
    val activity = LocalActivity.current
    ReadAgainWhenBack(
        key = viewModel,
        shown = shown,
        firstShowDone = { viewModel.firstShowDone },
        cardOn = { conversation.cardOn(id) },
        onShown = { viewModel.onShown(keepShown = true) },
        onLeft = {
            val leaving = activity?.isChangingConfigurations != true
            cardLeft(
                leaving = leaving,
                hidden = { viewModel.onHidden(leftForGood = it) },
                closeFiles = { viewModel.closeDecryptedAttachments(keepOpened = it) },
                cardOff = { conversation.cardOff(id) },
            )
            if (!leaving) {
                conversation.cardKept(id) { open ->
                    viewModel.onHidden(leftForGood = true)
                    // The core's decrypted copy is one per message: the reader that shows this one still reads from it,
                    // maybe after the key's unlock window, and closes it itself (#1514).
                    if (id in open || viewModel.shownId.value in open) {
                        viewModel.closeDecryptedAttachments(release = {})
                    } else {
                        viewModel.closeDecryptedAttachments()
                    }
                    viewModel.dismissLinkPreview()
                }
            }
        },
    )
}

/**
 * A card left the composition. Scrolled away, collapsed or closed ([leaving]): a link or file still waiting never
 * opens by itself later, when the card shows again (#696, #1547), and the card is off. A rotation keeps the message
 * open and the card on, but still drops its decrypted files and a waiting "Open this file?", as the reader does
 * (#1547 review, #2009): no plaintext copy stays on disk until the card leaves the screen.
 */
internal fun cardLeft(
    leaving: Boolean,
    hidden: (leftForGood: Boolean) -> Unit,
    closeFiles: (keepOpened: Boolean) -> Unit,
    cardOff: () -> Unit,
) {
    hidden(leaving)
    closeFiles(!leaving)
    if (leaving) cardOff()
}

/**
 * Whether an item at [offset] of [size] shows enough between [viewportStart] and [viewportEnd] to count as seen
 * (#1383 review): half of it, or half the viewport for an item taller than the viewport.
 */
internal fun shownEnough(
    offset: Int,
    size: Int,
    viewportStart: Int,
    viewportEnd: Int,
): Boolean {
    val visible = minOf(viewportEnd, offset + size) - maxOf(viewportStart, offset)
    return visible > 0 && visible * 2 >= minOf(size, viewportEnd - viewportStart)
}

/** Whether a card listed above [key] in [keys], the items on screen in list order, still loads (#2958). */
internal fun loadingAbove(
    key: Any,
    keys: List<Any>,
    laidOut: Map<Any, LaidOut>,
): Boolean = keys.takeWhile { it != key }.any { laidOut[it] == LaidOut.PENDING }

/** Where an item of the list is: its [key], and its [offset] and [size] along the list, in px. */
internal data class ListSpot(
    val key: Any,
    val offset: Int,
    val size: Int,
)

/**
 * The keys of the [items] on screen (in list order) shown enough to count as seen (#1383 review), each card's [laidOut]
 * state by key (a key with none counts as laid out). Never one only prefetched below the screen, or whose header alone
 * peeks in ([shownEnough]), nor one at or below a card on screen still being laid out ([LaidOut.PENDING], #2225 QA,
 * #2225 review), which may only seem on screen because that card has no height yet: before its page is drawn a card is
 * only its header, which fits on screen. A card timed out ([LaidOut.TIMED_OUT], #2272) no longer holds the ones below
 * it, but isn't seen itself until it has its height: a sender controls whether its page ever draws, and its header
 * alone isn't the message seen. An item in [previous] (the last result) stays seen while it's still on screen enough
 * (#2225 self-review): a card's own reload (images released once seen, or its quote opened), or one above it, mustn't
 * stop it being seen and restart its read.
 */
internal fun seenCards(
    items: List<ListSpot>,
    laidOut: Map<Any, LaidOut>,
    previous: Set<Any>,
    viewportStart: Int,
    viewportEnd: Int,
): Set<Any> {
    val unsettled =
        items.indexOfFirst {
            laidOut[it.key] == LaidOut.PENDING && partlyOnScreen(it.offset, it.size, viewportStart, viewportEnd)
        }
    return items
        .filterIndexed { i, it ->
            val own = laidOut[it.key] ?: LaidOut.DONE
            (it.key in previous || ((unsettled < 0 || i < unsettled) && own == LaidOut.DONE)) &&
                shownEnough(it.offset, it.size, viewportStart, viewportEnd)
        }.mapTo(HashSet()) { it.key }
}

/**
 * Whether an item at [offset] of [size] has any part between [viewportStart] and [viewportEnd] (#2220): one starting
 * at the bottom edge, or only prefetched beyond it, hasn't.
 */
internal fun partlyOnScreen(
    offset: Int,
    size: Int,
    viewportStart: Int,
    viewportEnd: Int,
): Boolean = offset < viewportEnd && offset + size > viewportStart

/**
 * An expanded message under its header (#1383): a progress line while it loads, the error and Try again if it
 * failed, or the reader's body ([MessageBodyContent], which never scrolls by itself) and the action row.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun ExpandedMessageCard(
    state: MessageState,
    onRetry: () -> Unit,
    headerExpanded: Boolean = false,
    onToggleHeader: () -> Unit = {},
    quoteShown: Boolean = false,
    onToggleQuote: () -> Unit = {},
    onLoadRemoteImages: () -> Unit = {},
    inlinePart: (String) -> InlinePart? = { null },
    onOpenLink: (Uri) -> Unit = {},
    onUnsnooze: () -> Unit = {},
    onOpenAttachment: (AttachmentInfo) -> Unit = {},
    onSaveAttachment: (AttachmentInfo) -> Unit = {},
    actions: CardActions = CardActions(),
    /** How tall a loading card is: the screen's height in a conversation, so nothing under it counts as shown. */
    loadingHeight: Dp = 0.dp,
    /**
     * Whether the card has its own height yet (#2225 QA, #2272): pending while it loads (timed out after
     * [MessageWebView.DRAW_MAX_MS]), or while an HTML body's page isn't drawn ([MessageBodyContent] says when it is);
     * a plain-text body has it at once. A failed card is timed out: it has no body to be seen (#2311).
     */
    onLaidOut: (LaidOut) -> Unit = {},
    /** The crypto banner's Unlock (#2764): null offers none. */
    onUnlockBody: (() -> Unit)? = null,
) {
    val html = (state as? MessageState.Ready)?.message?.body is MessageBody.Html
    // A body that's slow to download doesn't hold the cards below it for ever (#2225 review): after as long as a page
    // may take to be drawn, a loading card is timed out (#2272): the cards below count again, but it has no body to
    // be seen.
    val loading = state is MessageState.Loading
    var loadingTooLong by remember(loading) { mutableStateOf(false) }
    LaunchedEffect(loading) {
        if (loading) {
            delay(MessageWebView.DRAW_MAX_MS)
            loadingTooLong = true
        }
    }
    if (!html) {
        val laidOut =
            when {
                // A failed card has its height, but only its error and Try again show: none of its body is seen,
                // so it doesn't count as seen itself, though the cards below it do (#2311).
                state is MessageState.Failed -> LaidOut.TIMED_OUT
                !loading -> LaidOut.DONE
                loadingTooLong -> LaidOut.TIMED_OUT
                else -> LaidOut.PENDING
            }
        SideEffect { onLaidOut(laidOut) }
    }
    Column(Modifier.fillMaxWidth().testTag(EXPANDED_CARD)) {
        when (state) {
            MessageState.Loading ->
                Box(Modifier.fillMaxWidth().heightIn(min = loadingHeight)) {
                    LinearProgressIndicator(Modifier.fillMaxWidth().padding(16.dp))
                }
            is MessageState.Failed ->
                Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp)) {
                    Text(stringResource(errorText(state.kind)))
                    // Moved or deleted (#748, #979): the reader says where it went and offers Go to. Try again
                    // stays, as in the reader, since a server hiccup can look the same (#962 review).
                    if (state.kind in GONE_KINDS) {
                        TextButton(onClick = actions.onOpenGone) {
                            Text(stringResource(R.string.conversation_open_message))
                        }
                    }
                    TextButton(onClick = onRetry) { Text(stringResource(R.string.message_list_retry)) }
                }
            is MessageState.Ready -> {
                MessageBodyContent(
                    // Unsubscribe is the full reader's (#1383): "Open message" leads there.
                    state = state.copy(unsubscribe = null),
                    headerExpanded = headerExpanded,
                    onToggleHeader = { onToggleHeader() },
                    quoteShown = quoteShown,
                    onToggleQuote = { onToggleQuote() },
                    onLoadRemoteImages = onLoadRemoteImages,
                    inlinePart = inlinePart,
                    onOpenLink = onOpenLink,
                    onUnsubscribe = {},
                    unsubscribeEmail = null,
                    unsubscribeSending = false,
                    onUnsnooze = onUnsnooze,
                    onOpenAttachment = onOpenAttachment,
                    onSaveAttachment = onSaveAttachment,
                    onBodyLaidOut = onLaidOut,
                    onUnlockBody = onUnlockBody,
                )
                // Wraps onto more lines at a large font, never cut off.
                FlowRow(Modifier.fillMaxWidth().padding(horizontal = 8.dp).testTag(CARD_ACTIONS)) {
                    CardAction(R.drawable.ic_mc_reply, R.string.message_reply) {
                        actions.onReply(state, ReplyKind.REPLY)
                    }
                    CardAction(R.drawable.ic_mc_reply_all, R.string.message_reply_all) {
                        actions.onReply(state, ReplyKind.REPLY_ALL)
                    }
                    CardAction(R.drawable.ic_mc_forward, R.string.message_forward) {
                        actions.onReply(state, ReplyKind.FORWARD)
                    }
                    CardAction(R.drawable.ic_mc_archive, R.string.message_archive) { actions.onArchive(state) }
                    CardAction(R.drawable.ic_mc_trash, R.string.message_delete) { actions.onDelete(state) }
                    CardAction(R.drawable.ic_mc_folder, R.string.message_move) { actions.onMove(state) }
                    CardAction(R.drawable.ic_mc_mail_open, R.string.conversation_open_message) { actions.onOpen(state) }
                }
            }
        }
    }
}

/** One of an expanded message's actions: its icon and label, a 48 dp button. */
@Composable
private fun CardAction(
    @DrawableRes icon: Int,
    @StringRes label: Int,
    onClick: () -> Unit,
) {
    TextButton(onClick = onClick, modifier = Modifier.heightIn(min = 48.dp)) {
        Icon(painterResource(icon), contentDescription = null, modifier = Modifier.size(18.dp))
        Text(stringResource(label), modifier = Modifier.padding(start = 8.dp))
    }
}

internal const val COLLAPSED_ROW = "conversation-collapsed-row"
internal const val EXPANDED_HEADER = "conversation-expanded-header"
internal const val EXPANDED_CARD = "conversation-expanded-card"
internal const val CARD_ACTIONS = "conversation-card-actions"
internal const val FOLD_ROW = "conversation-fold-row"
internal const val OLDER_ROW = "conversation-older-row"

/** Most messages the core reads of one conversation (`MAX_THREAD_MESSAGES` in `mailcrane-ffi`, #2905). */
internal const val CONVERSATION_READ_CAP = 500

/**
 * Most unread messages older than the newest [CONVERSATION_READ_CAP] the core also reads (`MAX_OLDER` in
 * `mailcrane-ffi`, #2905 review). A read that holds this many may have left older unread ones out.
 */
internal const val CONVERSATION_OLDER_UNREAD = 250

/** Most pages of older messages a visit reads (`MAX_PAGES` in `mailcrane-ffi`, #2931). */
internal const val CONVERSATION_MAX_PAGES = 20

/** The messages the reads left out (#2935, #2931), and the pages of them read during this visit. */
data class OlderMessages(
    /** How many messages of the conversation aren't shown: 0 when every one is. */
    val leftOut: Int = 0,
    /** The pages read so far, at most [CONVERSATION_MAX_PAGES]. */
    val pages: Int = 0,
    val loading: Boolean = false,
    /** The last page failed to read: the row says so, and a tap tries again. */
    val failed: Boolean = false,
)

/** The order the core picks a conversation's newest by (#2905 review): when each arrived, then id. */
private val BY_ARRIVAL = compareBy<MessageSummary>({ it.arrival }, { it.id })

/** The order a conversation's messages are listed in, oldest first (#2931): by date, then id, as the core lists. */
private val BY_DATE = compareBy<MessageSummary>({ it.date }, { it.id })

/** Whether [message] comes after [key] by arrival (#2931): newer than where the read's whole run ends. */
internal fun arrivedAfter(
    message: MessageSummary,
    key: ArrivalKey,
): Boolean = message.arrival > key.arrival || (message.arrival == key.arrival && message.id > key.id)

/**
 * Whether [read] may have left older unread messages out (#2905 self-review): it holds [CONVERSATION_OLDER_UNREAD]
 * unread ones older than its newest [CONVERSATION_READ_CAP] by arrival, the most the core reads. Not by its size:
 * the messages the screen keeps (read ones pushed out of the newest, mostly) add to it.
 */
internal fun unreadCut(read: List<MessageSummary>): Boolean =
    read.size >= CONVERSATION_READ_CAP + CONVERSATION_OLDER_UNREAD &&
        read.sortedWith(BY_ARRIVAL.reversed()).drop(CONVERSATION_READ_CAP).count { !it.isSeen } >=
        CONVERSATION_OLDER_UNREAD

/**
 * The ids a read at the cap keeps (#2905 review), most needed first, since the core takes at most the first
 * [CONVERSATION_READ_CAP] + [CONVERSATION_OLDER_UNREAD]: the copies cards [followed] after a move, which no read
 * may have listed yet, then the [expanded] cards [shown], then the rest of [shown]. An expanded id no longer shown
 * is left out: it may be long gone, and would take a shown one's place.
 */
internal fun conversationKeep(
    shown: List<Long>,
    followed: Collection<Long>,
    expanded: Set<Long>,
): List<Long> {
    val listed = shown.toHashSet()
    return (followed + expanded.filter { it in listed } + shown).distinct()
}

/**
 * Whether swiping [action] takes a message out of the conversation, so its row stays swiped away until the
 * list drops it (or comes back after [app.mailcrane.ui.messagelist.SWIPE_REMOVE_TIMEOUT_MS] if it didn't).
 * Delete and Archive do: the copy that was here is hidden at once, and an archived copy shows up again only
 * once its folder syncs, not before (#572 QA, case 2). A row that sprang back would vanish a moment later.
 */
internal fun conversationSwipeRemovesRow(action: SwipeAction): Boolean =
    action == SwipeAction.DELETE || action == SwipeAction.ARCHIVE
