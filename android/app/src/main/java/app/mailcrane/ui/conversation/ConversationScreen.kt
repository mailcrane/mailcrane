package app.mailcrane.ui.conversation

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.NavLog
import app.mailcrane.R
import app.mailcrane.core.ActionFailure
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.MessageAction
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.UNDO_WINDOW_MS
import app.mailcrane.settings.AppSettings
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
import app.mailcrane.ui.folders.takesMoves
import app.mailcrane.ui.message.MoveDialog
import app.mailcrane.ui.messagelist.HandedNotice
import app.mailcrane.ui.messagelist.HandedUndo
import app.mailcrane.ui.messagelist.MessageRow
import app.mailcrane.ui.messagelist.RowDateStyle
import app.mailcrane.ui.messagelist.SwipeHandlers
import app.mailcrane.ui.messagelist.SwipeableRow
import app.mailcrane.ui.messagelist.UndoHandOff
import app.mailcrane.ui.messagelist.UndoOffer
import app.mailcrane.ui.messagelist.currentMinute
import app.mailcrane.ui.messagelist.errorText
import app.mailcrane.ui.messagelist.runSwipeAction
import app.mailcrane.ui.messagelist.showListUndo
import app.mailcrane.ui.messagelist.swipeA11yLabel
import app.mailcrane.ui.messagelist.swipeCoreAction
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import app.mailcrane.ui.components.undoTimeLeft as timeLeftOf

/** The messages of one conversation, oldest first, across folders (M4-02). */
@HiltViewModel(assistedFactory = ConversationViewModel.Factory::class)
class ConversationViewModel
    @AssistedInject
    constructor(
        private val core: MailboxCore,
        settings: AppSettings,
        @Assisted private val threadId: Long,
        private val clock: UndoClock,
        private val handOff: UndoHandOff = UndoHandOff(),
    ) : ViewModel() {
        @AssistedFactory
        interface Factory {
            fun create(threadId: Long): ConversationViewModel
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

        private val _moveTargets = MutableStateFlow<Pair<Long, List<FolderSummary>>?>(null)

        /** While a Move swipe's dialog is open: the message, and the folders of its account to offer. */
        val moveTargets: StateFlow<Pair<Long, List<FolderSummary>>?> = _moveTargets.asStateFlow()

        // The account of the message the Move dialog is for (#839).
        private var movingAccount = 0L

        private var loading: Job? = null

        // Main thread only: offers already undone, by an Undo's click or its snackbar's coroutine (#1135).
        private val undone = RecentKeys<UndoOffer>()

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

        /** The screen is (again) on show: swipes completing now offer Undo here. */
        fun shown() {
            closed = false
        }

        /**
         * The conversation really closed (Back, another folder or account, or emptied): its Undo goes to the list
         * now, for the time left, and a swipe still in flight hands its Undo (or its refusal) over when it
         * completes (#815). Reopening never shows the same offer again.
         */
        fun close() {
            closed = true
            val left = _undo.value
            left.offer?.let { offer ->
                if (undoTimeLeft(offer) > 0) handOff.handToList(offer, left.offerAccount)
                offerDone(offer)
            }
        }

        /**
         * Undo offers handed over and not yet taken: a message opened from this conversation and archived or
         * deleted in the reader hands its Undo here, as it does to the list (#1369).
         */
        val handedOffers: StateFlow<HandedUndo?> = handOff.pending

        /** Notices for swipes refused after their screen had gone (#1369). */
        val handedNotices: StateFlow<HandedNotice?> = handOff.notice

        /**
         * Takes [handed] when it is for this conversation's account and no other screen took it first. It then
         * becomes this conversation's offer, unless a newer one is on offer, and goes on to the list if the
         * conversation closes within its window. A closed conversation takes nothing: what it handed is the list's.
         */
        fun takeHanded(handed: HandedUndo) {
            if (closed || !takesFor(handed.accountId) || !handOff.taken(handed)) return
            _undo.update {
                val current = it.offer
                if (current == null || current.offeredAt <= handed.offer.offeredAt) {
                    it.copy(offer = handed.offer, offerAccount = handed.accountId)
                } else {
                    it
                }
            }
        }

        /** Takes a handed notice for this conversation's account; true when it is still fresh enough to show. */
        fun takeNotice(notice: HandedNotice): Boolean =
            !closed &&
                takesFor(notice.accountId) &&
                handOff.noticeTaken(notice) &&
                clock.now() - notice.at < UNDO_WINDOW_MS

        // A conversation is one account's: what was handed for it, once its messages are read.
        private fun takesFor(accountId: Long): Boolean = _messages.value?.any { it.accountId == accountId } == true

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
            undo(offer.messageId)
        }

        /**
         * Runs [action] on [message] through the core, as a swipe in the list does. Move asks for a folder.
         * Archive leaves a message that is already archived alone and says so (#571).
         */
        fun swipe(
            message: MessageSummary,
            action: SwipeAction,
        ) {
            when (action) {
                SwipeAction.MOVE -> startMove(message)
                SwipeAction.ARCHIVE -> archive(message)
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
        private fun archive(message: MessageSummary) =
            run(
                message.id,
                message.accountId,
                MessageAction.Archive,
                undoable = true,
                swipe = SwipeAction.ARCHIVE,
            )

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
                if (!undone) notices.post(R.string.swipe_undo_too_late)
            }
        }

        private fun run(
            messageId: Long,
            accountId: Long,
            action: MessageAction,
            undoable: Boolean,
            swipe: SwipeAction,
        ) {
            _undo.update { it.copy(inFlight = it.inFlight + 1) }
            viewModelScope.launch {
                // Before the call, where the core's hold starts (#679 review), on the monotonic clock.
                val offeredAt = clock.now()
                val refused = runSwipeAction(core, messageId, action, undoable)
                if (closed) {
                    // The screen has gone: the list hears about it, within the Undo window only (#815).
                    _undo.update { it.copy(inFlight = it.inFlight - 1) }
                    if (refused != null) {
                        handOff.notice(refused, accountId, clock.now())
                    } else if (undoable) {
                        val offer = UndoOffer(messageId, swipe, offeredAt)
                        if (undoTimeLeft(offer) > 0) handOff.handToList(offer, accountId)
                    }
                    return@launch
                }
                _undo.update {
                    it.copy(
                        inFlight = it.inFlight - 1,
                        offer = if (refused == null && undoable) UndoOffer(messageId, swipe, offeredAt) else it.offer,
                        offerAccount = if (refused == null && undoable) accountId else it.offerAccount,
                    )
                }
                if (refused != null) notices.post(refused)
            }
        }

        /**
         * Reads the conversation. A failed read never looks empty (#781): an empty conversation closes, so a
         * passing failure (the database busy with a sync) sent the user back to the list. The messages already
         * shown stay, the failure is said, and the next change reads again.
         */
        private suspend fun load() {
            try {
                _messages.value = core.listThreadMessages(threadId)
                _loadFailed.value = false
            } catch (e: SyncFailure) {
                // Said once per run of failures, not once per read while a sync keeps the database busy, so the
                // notices never queue up ahead of an Undo (#798 review).
                if (!_loadFailed.value) {
                    notices.post(if (e is SyncFailure.Failed) errorText(e.kind) else R.string.sync_error_storage)
                }
                _loadFailed.value = true
            }
        }

        /** Try again after a failed first read (#798 review). */
        fun retryLoad() = reload()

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
    onOpenMessage: (Long) -> Unit,
    /** The message ids shown, in order, for "After deleting or moving" (M4-15). */
    onShownMessages: (List<Long>) -> Unit = {},
    /**
     * Whether leaving now closes the conversation (Back, another folder or account, the whole mailbox screen
     * going), rather than a message opening over it in single pane (#800). The caller says "covered" only while
     * a message is open over it. Only a close hands the Undo to the list; under a message the offer
     * stays here and shows again, for the time left, when the conversation comes back.
     */
    closing: () -> Boolean = { true },
    viewModel: ConversationViewModel =
        hiltViewModel<ConversationViewModel, ConversationViewModel.Factory>(
            key = "thread-$threadId",
            creationCallback = { factory -> factory.create(threadId) },
        ),
) {
    val messages by viewModel.messages.collectAsStateWithLifecycle()
    val list = messages
    val undo by viewModel.undo.collectAsStateWithLifecycle()
    // A conversation that became empty (all moved away) closes, once its swipes are done; an Undo still on
    // offer goes to the list rather than being lost with the screen (#571).
    LaunchedEffect(list, undo.inFlight) {
        if (list != null && list.isEmpty() && undo.inFlight == 0) {
            NavLog.event("conversation $threadId closes: empty after its swipes")
            viewModel.close()
            onBack()
        }
    }
    val shown by rememberUpdatedState(onShownMessages)
    LaunchedEffect(list) { list?.let { messages -> shown(messages.map { it.id }) } }
    val snackbar = remember { SnackbarHostState() }
    val resources = LocalResources.current
    // Held until shown, and shown again by the next screen if a rotation cuts one short (#1149).
    CollectPending(viewModel.notices) { snackbar.showSnackbar(resources.getString(it)) }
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
    // What a message opened from here hands over (#1369): taken once the messages are read, so the account is known.
    LaunchedEffect(viewModel, list != null) {
        viewModel.handedOffers.collect { handed -> if (handed != null) viewModel.takeHanded(handed) }
    }
    LaunchedEffect(viewModel, list != null) {
        viewModel.handedNotices.collect { notice ->
            if (notice != null && viewModel.takeNotice(notice)) {
                snackbar.showSnackbar(resources.getString(notice.message))
            }
        }
    }
    val isClosing by rememberUpdatedState(closing)
    DisposableEffect(viewModel) {
        viewModel.shown()
        onDispose { if (isClosing()) viewModel.close() }
    }
    val moveTargets by viewModel.moveTargets.collectAsStateWithLifecycle()
    moveTargets?.let { (_, folders) ->
        MoveDialog(folders = folders, onPick = viewModel::move, onDismiss = viewModel::cancelMove)
    }
    val swipes by viewModel.swipes.collectAsStateWithLifecycle()
    val loadFailed by viewModel.loadFailed.collectAsStateWithLifecycle()
    ConversationContent(
        title = title,
        messages = list,
        loadFailed = loadFailed,
        onRetry = viewModel::retryLoad,
        onBack = onBack,
        onOpenMessage = onOpenMessage,
        // No swipe until the settings are read (#696).
        swipe =
            SwipeHandlers(
                right = swipes?.first ?: SwipeAction.NONE,
                left = swipes?.second ?: SwipeAction.NONE,
                onSwipe = viewModel::swipe,
            ),
        snackbar = snackbar,
        onUndoTapped = { if (it is UndoOffer) viewModel.undoOnce(it) },
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ConversationContent(
    title: String,
    messages: List<MessageSummary>?,
    onBack: () -> Unit,
    onOpenMessage: (Long) -> Unit,
    /** Swipes on the messages, as in the list (#552). */
    swipe: SwipeHandlers = SwipeHandlers(),
    snackbar: SnackbarHostState = remember { SnackbarHostState() },
    /** An Undo tapped, told at the click so a rotation in the same frame can't lose it (#1135). */
    onUndoTapped: (offer: Any) -> Unit = {},
    /** The first read failed (#798 review): said with Try again instead of loading forever. */
    loadFailed: Boolean = false,
    onRetry: () -> Unit = {},
) {
    val locale = LocalConfiguration.current.locales[0]
    val now by currentMinute()
    Scaffold(
        snackbarHost = { UndoSnackbarHost(snackbar, onUndoTapped) },
        topBar = {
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
        LazyColumn(
            Modifier.fillMaxSize().padding(padding).testTag("conversation"),
            flingBehavior = tapThroughFling(),
        ) {
            items(messages, key = { it.id }) { message ->
                // A message that leaves the conversation (moved to Spam or Trash, archived) goes smoothly, and
                // the rows below close the gap, as in the list (#579, #341).
                Column(Modifier.animateItem()) {
                    SwipeableRow(
                        right = swipe.right,
                        left = swipe.left,
                        a11yLabel = { swipeA11yLabel(it, message) },
                        onSwipe = { swipe.onSwipe(message, it) },
                        removesRow = ::conversationSwipeRemovesRow,
                    ) {
                        MessageRow(
                            message = message,
                            now = now,
                            locale = locale,
                            modifier = Modifier.clickable { onOpenMessage(message.id) },
                            showAccount = false,
                            // Inside a conversation each message shows its time too (#399).
                            dateStyle = RowDateStyle.CONVERSATION,
                        )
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
 * Whether swiping [action] takes a message out of the conversation, so its row stays swiped away until the
 * list drops it (or comes back after [app.mailcrane.ui.messagelist.SWIPE_REMOVE_TIMEOUT_MS] if it didn't).
 * Delete and Archive do: the copy that was here is hidden at once, and an archived copy shows up again only
 * once its folder syncs, not before (#572 QA, case 2). A row that sprang back would vanish a moment later.
 */
internal fun conversationSwipeRemovesRow(action: SwipeAction): Boolean =
    action == SwipeAction.DELETE || action == SwipeAction.ARCHIVE
