package app.mailcrane.ui.messagelist

import android.content.res.Resources
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.VisibilityThreshold
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyItemScope
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExtendedFloatingActionButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.SwipeToDismissBox
import androidx.compose.material3.SwipeToDismissBoxDefaults
import androidx.compose.material3.SwipeToDismissBoxState
import androidx.compose.material3.SwipeToDismissBoxValue
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.onLongClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import app.mailcrane.R
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.ThreadSummary
import app.mailcrane.settings.SwipeAction
import app.mailcrane.ui.components.CollectPending
import app.mailcrane.ui.components.ColourFlagSheet
import app.mailcrane.ui.components.EmptyFolderState
import app.mailcrane.ui.components.MailcraneTopBar
import app.mailcrane.ui.components.UndoSnackbarHost
import app.mailcrane.ui.components.dismissShownUndo
import app.mailcrane.ui.components.followUndoOffers
import app.mailcrane.ui.components.showUndo
import app.mailcrane.ui.components.tapThroughFling
import app.mailcrane.ui.folders.takesMoves
import app.mailcrane.ui.message.MoveDialog
import app.mailcrane.ui.text.ltrIsolate
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import java.time.ZonedDateTime
import java.util.Locale

/**
 * The messages of folder [folderId], newest first. [onCompose] adds a compose button, which carries
 * [composeFabModifier] (for the shared transition into the compose screen). [notice] is shown once
 * in a snackbar, then [onNoticeShown] is called.
 */
@Composable
fun MessageListScreen(
    folderId: Long,
    title: String,
    /** The account whose mailbox this is, for what a closed conversation hands over (#839); null takes any. */
    accountId: Long? = null,
    onOpenMessage: (Long) -> Unit,
    onCompose: (() -> Unit)? = null,
    composeFabModifier: Modifier = Modifier,
    notice: String? = null,
    onNoticeShown: () -> Unit = {},
    onOpenFolders: (() -> Unit)? = null,
    folders: List<FolderSummary> = emptyList(),
    onOpenSearch: (() -> Unit)? = null,
    onOpenThread: (Long, String) -> Unit = { _, _ -> },
    /** The ids shown, in order, for next/previous message (M4-13). */
    onShownMessages: (List<Long>) -> Unit = {},
    /** Shown under the top bar, above the messages: "Sign in again" (#663). */
    banner: (@Composable () -> Unit)? = null,
    /** A sync found the account's sign-in expired (#663): re-read the accounts, so the banner shows. */
    onSignInExpired: () -> Unit = {},
    /** Each account's address by id, to name a row's account in All inboxes (#1420). */
    accountLabels: Map<Long, String> = emptyMap(),
    /** The message open in the other pane, marked in the list (#1450): by its ids; none in one pane. */
    openMessageIds: Set<Long> = emptySet(),
    /** An Undo handed over by a conversation that closed while offering it (#571), and its "shown". */
    viewModel: MessageListViewModel =
        hiltViewModel<MessageListViewModel, MessageListViewModel.Factory>(
            key = "folder-$folderId",
            creationCallback = { factory -> factory.create(folderId) },
        ),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    // Each time the list comes back on screen, it catches up on what it missed (#745).
    LaunchedEffect(viewModel) { viewModel.onShown() }
    val shown by rememberUpdatedState(onShownMessages)
    LaunchedEffect(state.messages) { shown(state.messages.map { it.id }) }
    val snackbar = remember { SnackbarHostState() }
    val resources = LocalResources.current
    val signInExpired by rememberUpdatedState(onSignInExpired)
    // One-off events are held until shown, and shown again by the next screen if a rotation cuts one short
    // (#1149). Re-reading the accounts for an expired sign-in is safe twice.
    CollectPending(viewModel.errors) { kind ->
        if (kind == SyncErrorKind.SIGN_IN_AGAIN) signInExpired()
        snackbar.showSnackbar(resources.getString(errorText(kind)))
    }
    CollectPending(viewModel.notices) { snackbar.showSnackbar(resources.getString(it)) }
    // The Unified Inbox: one account that couldn't sync (#770), named.
    CollectPending(viewModel.accountFailures) { failure ->
        if (failure.kind == SyncErrorKind.SIGN_IN_AGAIN) signInExpired()
        snackbar.showSnackbar(
            resources.getString(
                R.string.sync_error_for_account,
                ltrIsolate(failure.email),
                resources.getString(errorText(failure.kind)),
            ),
        )
    }
    // Swipes' and bulk actions' Undo: only the newest shows, for what is left of its own window (#656).
    LaunchedEffect(viewModel) {
        followUndoOffers(
            offers = viewModel.undoOffer,
            timeLeft = viewModel::undoTimeLeft,
            show = { offer, timeLeft -> showListUndo(snackbar, resources, offer, timeLeft) },
            // Once per offer: the tap's click may have undone it already (#1135).
            onUndo = viewModel::undoOnce,
            onDone = viewModel::undoOfferDone,
            dismissShowing = snackbar::dismissShownUndo,
        )
    }
    // What a closed conversation handed over (#571, #815): its Undo joins the list's own offers, for the time
    // left, and a late swipe's refusal is said here.
    // Only what belongs to this list's account, or any in All inboxes (#839).
    LaunchedEffect(viewModel, accountId) {
        viewModel.handedOffers.collect { handed ->
            if (handed != null && viewModel.takesFor(handed.accountId, accountId)) viewModel.takeHanded(handed)
        }
    }
    LaunchedEffect(viewModel, accountId) {
        viewModel.handedNotices.collect { notice ->
            if (notice != null && viewModel.takesFor(notice.accountId, accountId) && viewModel.takeNotice(notice)) {
                snackbar.showSnackbar(resources.getString(notice.message))
            }
        }
    }
    val swipes by viewModel.swipes.collectAsStateWithLifecycle()
    var moving by rememberSaveable { mutableStateOf<Long?>(null) }
    moving?.let { messageId ->
        MoveDialog(
            folders = folders.filter { it.id != folderId && it.takesMoves },
            onPick = {
                moving = null
                viewModel.move(messageId, it)
            },
            onDismiss = { moving = null },
        )
    }
    var movingThread by rememberSaveable { mutableStateOf<Long?>(null) }
    movingThread?.let { threadId ->
        MoveDialog(
            folders = folders.filter { it.id != folderId && it.takesMoves },
            onPick = {
                movingThread = null
                viewModel.moveThread(threadId, it)
            },
            onDismiss = { movingThread = null },
        )
    }
    val swipeHandlers =
        SwipeHandlers(
            // No swipe until the settings are read (#696).
            right = swipes?.first ?: SwipeAction.NONE,
            left = swipes?.second ?: SwipeAction.NONE,
            onSwipe = { message, action ->
                if (action == SwipeAction.MOVE) moving = message.id else viewModel.swipe(message, action)
            },
            onSwipeThread = { thread, action ->
                if (action == SwipeAction.MOVE) {
                    movingThread = thread.threadId
                } else {
                    viewModel.swipeThread(thread, action)
                }
            },
        )
    // Handed back only once shown: if the list leaves mid-way (opening a message), it shows on return (#680).
    LaunchedEffect(viewModel) {
        viewModel.actionsUndone.map { it.firstOrNull() }.distinctUntilChanged().collectLatest { notice ->
            if (notice == null) return@collectLatest
            snackbar.showSnackbar(resources.getString(notice))
            viewModel.actionUndoneShown(notice)
        }
    }
    // Multi-select (M4-14): its Undo offers come with the swipes' above. A permanent delete is said, with
    // no Undo it couldn't keep.
    CollectPending(viewModel.deletedForGood) { count ->
        val text = resources.getQuantityString(bulkUndoLabel(BulkUndoKind.DELETED_FOR_GOOD), count, count)
        snackbar.showSnackbar(text)
    }
    val moveTargets by viewModel.moveTargets.collectAsStateWithLifecycle()
    moveTargets?.let { targets ->
        MoveDialog(folders = targets, onPick = viewModel::bulkMove, onDismiss = viewModel::cancelMove)
    }
    // A Delete that would be permanent (in Trash, or an account without one) asks first.
    if (state.confirmDeleteForGood > 0) {
        DeleteForGoodDialog(
            count = state.confirmDeleteForGood,
            onConfirm = viewModel::confirmDeleteForGood,
            onDismiss = viewModel::cancelDeleteForGood,
        )
    }
    // Colour flags for the selection (#262): a pick sets or clears it on every selected row, with Undo.
    var colouring by rememberSaveable { mutableStateOf(false) }
    // Selecting ended some other way (a reload, another action): the sheet doesn't come back by itself.
    LaunchedEffect(state.selecting) { if (!state.selecting) colouring = false }
    val colourNotice by viewModel.colourNotice.collectAsStateWithLifecycle()
    val keptHere = stringResource(R.string.colour_flags_local_only)
    LaunchedEffect(colourNotice) {
        if (colourNotice) {
            val accounts = viewModel.colourNoticeAccounts()
            if (accounts.isNotEmpty()) {
                // Marked as it appears (#944 review): leaving while it shows doesn't bring it back.
                viewModel.colourNoticeShown(accounts)
                snackbar.showSnackbar(keptHere)
            }
        }
    }
    if (colouring && state.selecting) {
        ColourFlagSheet(
            on = state.selectedColourFlags,
            onToggle = { flag, on ->
                colouring = false
                viewModel.colourFlagSelection(flag, on)
            },
            onDismiss = { colouring = false },
        )
    }
    // "Block sender" for the selection (#3025): the sheet goes with the selection.
    val blockCandidates by viewModel.blockCandidates.collectAsStateWithLifecycle()
    LaunchedEffect(viewModel) { viewModel.followBlockCandidates() }
    var blocking by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(state.selecting) { if (!state.selecting) blocking = false }
    if (blocking && state.selecting) {
        val offered = rememberOffered(blockCandidates)
        if (offered.isNotEmpty()) {
            BlockSenderSheet(
                candidates = offered,
                accountNames = accountLabels,
                onBlock = {
                    blocking = false
                    viewModel.block(it)
                },
                onDismiss = { blocking = false },
            )
        }
    }
    val selection =
        SelectionHandlers(
            onToggleMessage = viewModel::toggleMessage,
            onToggleThread = viewModel::toggleThread,
            onClear = viewModel::clearSelection,
            onAction = viewModel::bulk,
            onMove = { viewModel.startMove(folders) },
            onColourFlags = { colouring = true },
            onBlockSender = { blocking = true }.takeIf { blockCandidates.isNotEmpty() },
            onDragStart = viewModel::startDragSelect,
            onDragTo = viewModel::dragSelectTo,
            onDragEnd = viewModel::endDragSelect,
            onSelectTo = viewModel::selectTo,
            onSelectAll = viewModel::selectAll,
        )
    val noticeShown by rememberUpdatedState(onNoticeShown)
    LaunchedEffect(notice) {
        if (notice != null) {
            snackbar.showSnackbar(notice)
            noticeShown()
        }
    }
    MessageListContent(
        banner = banner,
        state = state,
        title = title,
        snackbar = snackbar,
        onUndoTapped = { if (it is ListUndoOffer) viewModel.undoOnce(it) },
        onRefresh = viewModel::refresh,
        onLoadMore = viewModel::loadMore,
        onOpenMessage = onOpenMessage,
        onCompose = onCompose,
        fabModifier = composeFabModifier,
        onOpenFolders = onOpenFolders,
        swipe = swipeHandlers,
        onOpenSearch = onOpenSearch,
        onOpenThread = onOpenThread,
        selection = selection,
        accountLabels = accountLabels,
        openMessageIds = openMessageIds,
        openThreadIdsOf = viewModel::openThreadIds,
    )
}

/** What swiping a row does, and the code that runs it: on a message row, or on a conversation row (#552). */
data class SwipeHandlers(
    val right: SwipeAction = SwipeAction.NONE,
    val left: SwipeAction = SwipeAction.NONE,
    val onSwipe: (MessageSummary, SwipeAction) -> Unit = { _, _ -> },
    val onSwipeThread: (ThreadSummary, SwipeAction) -> Unit = { _, _ -> },
)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun MessageListContent(
    state: MessageListState,
    title: String,
    snackbar: SnackbarHostState,
    onRefresh: () -> Unit,
    /** An Undo tapped, told at the click so a rotation in the same frame can't lose it (#1135). */
    onUndoTapped: (offer: Any) -> Unit = {},
    onLoadMore: () -> Unit,
    onOpenMessage: (Long) -> Unit = {},
    onOpenFolders: (() -> Unit)? = null,
    onOpenThread: (Long, String) -> Unit = { _, _ -> },
    listState: LazyListState = rememberLazyListState(),
    onCompose: (() -> Unit)? = null,
    fabModifier: Modifier = Modifier,
    swipe: SwipeHandlers = SwipeHandlers(),
    onOpenSearch: (() -> Unit)? = null,
    selection: SelectionHandlers = SelectionHandlers(),
    /** Shown under the top bar, above the messages: "Sign in again" (#663). */
    banner: (@Composable () -> Unit)? = null,
    /** Each account's address by id, to name a row's account in All inboxes (#1420). */
    accountLabels: Map<Long, String> = emptyMap(),
    /** The message open in the other pane, marked in the list (#1450): by its ids; none in one pane. */
    openMessageIds: Set<Long> = emptySet(),
    /** The conversations of these open messages (#2336), to find their rows in the threads view. */
    openThreadIdsOf: suspend (List<Long>) -> Set<Long> = { emptySet() },
) {
    // Back ends selection before it leaves the screen (M4-14).
    BackHandler(enabled = state.selecting) { selection.onClear() }
    val fabShown = onCompose != null && !state.selecting
    // The compose button's height, so the list's end can scroll clear of it at any font scale (#464);
    // the Scaffold already keeps both above the navigation bar. Saved, so a list restored at its end
    // (Back, another folder, rotation) has the space on its first frame; until the first measure,
    // the button's minimum height, which it keeps up to the largest font scale Android offers. Saved in
    // dp, so a restore after a density change (Display size, another display) gives the same space (#497).
    var fabHeightDp by rememberSaveable { mutableFloatStateOf(0f) }
    // Seen inside a lookahead scope (the shared transition into Compose): only its pass counts.
    var lookahead by remember { mutableStateOf(false) }
    val fabHeight = if (fabHeightDp > 0f) fabHeightDp.dp else FAB_MIN_HEIGHT
    // Kept while selecting, so the rows don't jump under the finger when a long-press starts it.
    val listEndPadding = if (onCompose != null) fabHeight + FAB_MARGIN else 0.dp
    Scaffold(
        topBar = {
            if (state.selecting) {
                SelectionTopBar(state, selection)
                return@Scaffold
            }
            MailcraneTopBar(
                title = { Text(title, maxLines = 1, overflow = TextOverflow.Ellipsis) },
                actions = {
                    if (onOpenSearch != null) {
                        IconButton(onClick = onOpenSearch) {
                            Icon(
                                painter = painterResource(R.drawable.ic_mc_search),
                                contentDescription = stringResource(R.string.search_open),
                            )
                        }
                    }
                },
                navigationIcon = {
                    if (onOpenFolders != null) {
                        IconButton(onClick = onOpenFolders) {
                            Icon(
                                painter = painterResource(R.drawable.ic_mc_menu),
                                contentDescription = stringResource(R.string.folders_open),
                            )
                        }
                    }
                },
            )
        },
        snackbarHost = { UndoSnackbarHost(snackbar, onUndoTapped) },
        floatingActionButton = {
            if (onCompose != null && fabShown) {
                val label = stringResource(R.string.compose_fab)
                ExtendedFloatingActionButton(
                    onClick = onCompose,
                    icon = { Icon(painterResource(R.drawable.ic_mc_compose), contentDescription = null) },
                    text = { Text(label) },
                    // Collapses to the icon while scrolling down, so it covers less of the list.
                    expanded = !listState.canScrollBackward,
                    // One label whether expanded or not: collapsed, the icon alone said nothing (M6-01).
                    modifier =
                        Modifier
                            // Outside the shared bounds, and in a transition only from the lookahead
                            // pass, which has the final size: the animated frames don't count (#471 review).
                            .layout { measurable, constraints ->
                                val placeable = measurable.measure(constraints)
                                if (isLookingAhead) lookahead = true
                                if (isLookingAhead || !lookahead) fabHeightDp = savedFabHeight(placeable.height, this)
                                layout(placeable.width, placeable.height) { placeable.place(0, 0) }
                            }.then(fabModifier)
                            .clearAndSetSemantics {
                                contentDescription = label
                                role = Role.Button
                                onClick {
                                    onCompose()
                                    true
                                }
                            },
                )
            }
        },
    ) { padding ->
        Column(Modifier.fillMaxSize().padding(padding)) {
            banner?.invoke()
            PullToRefreshBox(
                isRefreshing = state.isRefreshing,
                onRefresh = onRefresh,
                modifier = Modifier.weight(1f).fillMaxWidth(),
            ) {
                when {
                    state.isLoading -> Centered { CircularProgressIndicator() }
                    state.loadError != null && state.messages.isEmpty() ->
                        Centered {
                            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                                Text(stringResource(errorText(state.loadError)))
                                TextButton(onClick = onRefresh) { Text(stringResource(R.string.message_list_retry)) }
                            }
                        }
                    state.messages.isEmpty() && state.isRefreshing ->
                        Centered {
                            Text(
                                text = stringResource(R.string.message_list_loading),
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    state.messages.isEmpty() -> EmptyFolderState()
                    else ->
                        Messages(
                            state = state,
                            listState = listState,
                            onLoadMore = onLoadMore,
                            onOpenMessage = onOpenMessage,
                            // No swipes while selecting: a stray swipe would act on one row only.
                            swipe = if (state.selecting) SwipeHandlers() else swipe,
                            onOpenThread = onOpenThread,
                            selection = selection,
                            endPadding = listEndPadding,
                            accountLabels = accountLabels,
                            openMessageIds = openMessageIds,
                            openThreadIdsOf = openThreadIdsOf,
                        )
                }
            }
        }
    }
}

/** The space Material 3's Scaffold leaves between a floating action button and the content's edge. */
private val FAB_MARGIN = 16.dp

/** Material 3's minimum floating action button height, used until the button has been measured. */
private val FAB_MIN_HEIGHT = 56.dp

/**
 * The compose button's measured height as it is saved for a restored list: in dp, so a restore at another
 * density (Display size, another display) gives the same end space (#497).
 */
internal fun savedFabHeight(
    heightPx: Int,
    density: Density,
): Float = with(density) { heightPx.toDp().value }

@Composable
private fun Messages(
    state: MessageListState,
    listState: LazyListState,
    onLoadMore: () -> Unit,
    onOpenMessage: (Long) -> Unit,
    swipe: SwipeHandlers,
    onOpenThread: (Long, String) -> Unit = { _, _ -> },
    selection: SelectionHandlers = SelectionHandlers(),
    /** Space after the last row, so it can scroll clear of the compose button (#464). */
    endPadding: Dp = 0.dp,
    /** Each account's address by id, to name a row's account in All inboxes (#1420). */
    accountLabels: Map<Long, String> = emptyMap(),
    /** The message open in the other pane, marked in the list (#1450): by its ids; none in one pane. */
    openMessageIds: Set<Long> = emptySet(),
    /** The conversations of these open messages (#2336), to find their rows in the threads view. */
    openThreadIdsOf: suspend (List<Long>) -> Set<Long> = { emptySet() },
) {
    val locale = LocalConfiguration.current.locales[0]
    val now by currentMinute()
    val loadMore by rememberUpdatedState(onLoadMore)
    val nearEnd by remember(listState) {
        derivedStateOf {
            val info = listState.layoutInfo
            val last = info.visibleItemsInfo.lastOrNull()?.index ?: return@derivedStateOf false
            last >= info.totalItemsCount - 1 - MessageListViewModel.LOAD_MORE_THRESHOLD
        }
    }
    // Asks again after each page arrives, in case the new end is still on screen.
    LaunchedEffect(nearEnd, state.messages.size) {
        if (nearEnd) loadMore()
    }
    // And once a read ends, as loadMore drops an ask made while one runs: a page that arrives before its load ends
    // (the load's own reload) or a reload after new mail that keeps the number of rows left the end with no ask
    // (#2172). Not after a failed load, which scrolling back to the end asks again, nor at the folder's end. After
    // BUSY, once a read of the list works (#2172 review). Keyed on the loads ended too: a load that starts and ends
    // within a frame leaves idle as it was.
    val idle = !state.isLoading && !state.isLoadingOlder
    val askAfterRead by rememberUpdatedState(
        nearEnd && !state.olderFailed && !state.olderBusy && !state.endReached,
    )
    LaunchedEffect(idle, state.olderLoadsEnded, state.olderBusy) {
        if (idle && askAfterRead) loadMore()
    }
    val byId = remember(state.messages) { state.messages.associateBy { it.id } }
    val today = now.toLocalDate()
    val showThreads = state.grouped && state.threads.isNotEmpty()
    val weekStart = firstDayOfWeek(locale)
    val threadEntries =
        remember(state.threads, showThreads, today, now.zone, weekStart) {
            if (showThreads) {
                withDateHeaders(
                    state.threads,
                    { it.lastDate },
                    today,
                    now.zone,
                    weekStart,
                )
            } else {
                emptyList()
            }
        }
    val messageEntries =
        remember(state.messages, showThreads, today, now.zone, weekStart) {
            if (showThreads) emptyList() else withDateHeaders(state.messages, { it.date }, today, now.zone, weekStart)
        }
    // Each row's key as the list draws it, for drag to select (#554).
    val targetsByKey =
        remember(state.messages, state.threads, showThreads) {
            if (showThreads) {
                state.threads.zip(rowTargets(true, state.messages, state.threads)).associate { (t, target) ->
                    "t${t.threadId}" as Any to target
                }
            } else {
                state.messages.associate { it.id as Any to RowTarget.Message(it.id) }
            }
        }
    val openThreadIds = rememberOpenThreadIds(showThreads, openMessageIds, byId, state.threads, openThreadIdsOf)
    // The open message's row, by its place in the list: each entry, a date header too, is one item (#2324). In the
    // threads view, the row of the open message's conversation, whichever of its messages is open ([isCurrentThread],
    // #2336); the first in the list when two are open.
    val openIndex =
        when {
            openMessageIds.isEmpty() -> -1
            showThreads ->
                threadEntries.indexOfFirst {
                    it is ListEntry.Row && isCurrentThread(it.item, openMessageIds, openThreadIds)
                }
            else -> messageEntries.indexOfFirst { it is ListEntry.Row && it.item.id in openMessageIds }
        }.takeIf { it >= 0 }
    FollowOpenRow(listState, openMessageIds, openIndex)
    LazyColumn(
        state = listState,
        // A tap as the list comes to rest opens the row (#905).
        flingBehavior = tapThroughFling(),
        modifier =
            Modifier.fillMaxSize().dragToSelect(
                listState = listState,
                targetOf = { targetsByKey[it] },
                onStart = selection.onDragStart,
                onDragTo = selection.onDragTo,
                onEnd = selection.onDragEnd,
            ),
        contentPadding = PaddingValues(bottom = endPadding),
    ) {
        if (showThreads) {
            for (entry in threadEntries) {
                when (entry) {
                    is ListEntry.Header ->
                        // Its own keys: switching to the message list replaces its headers, not slides them (#1036 review).
                        stickyHeader(key = "t-${entry.key}", contentType = "header") {
                            DateHeader(entry.group, today, locale, slidingHeader(listState, "t-${entry.key}"))
                        }
                    is ListEntry.Row ->
                        item(key = "t${entry.item.threadId}", contentType = "thread") {
                            // Rows that leave or arrive move the others smoothly (#341).
                            Box(Modifier.animateItem()) {
                                ThreadItem(
                                    entry.item,
                                    byId,
                                    now,
                                    locale,
                                    swipe,
                                    onOpenMessage,
                                    onOpenThread,
                                    state,
                                    selection,
                                    accountLabels,
                                    openMessageIds,
                                    openThreadIds,
                                )
                            }
                        }
                }
            }
        } else {
            for (entry in messageEntries) {
                when (entry) {
                    is ListEntry.Header ->
                        stickyHeader(key = entry.key, contentType = "header") {
                            DateHeader(entry.group, today, locale, slidingHeader(listState, entry.key))
                        }
                    is ListEntry.Row -> {
                        val message = entry.item
                        item(key = message.id, contentType = "message") {
                            // Rows that leave or arrive move the others smoothly (#341).
                            Column(Modifier.animateItem()) {
                                SwipeableRow(
                                    right = swipe.right,
                                    left = swipe.left,
                                    a11yLabel = { swipeA11yLabel(it, message) },
                                    onSwipe = { swipe.onSwipe(message, it) },
                                ) { actions ->
                                    MessageRow(
                                        message = message,
                                        now = now,
                                        locale = locale,
                                        modifier =
                                            Modifier.selectable(
                                                message.id,
                                                state,
                                                selection,
                                                onOpenMessage,
                                                actions,
                                            ),
                                        selecting = state.selecting,
                                        selected = message.id in state.selectedMessages,
                                        onAvatarClick = { selection.onToggleMessage(message.id) },
                                        accountLabel = accountLabels[message.accountId],
                                        current = message.id in openMessageIds,
                                    )
                                }
                                RowDivider()
                            }
                        }
                    }
                }
            }
        }
        if (state.isLoadingOlder) {
            item(key = "loading-older", contentType = "progress") {
                Box(Modifier.fillMaxWidth().padding(16.dp), contentAlignment = Alignment.Center) {
                    CircularProgressIndicator()
                }
            }
        }
    }
}

/** One conversation: a plain message row when it holds one message, else a thread row (M4-02). */
@Composable
private fun ThreadItem(
    thread: ThreadSummary,
    byId: Map<Long, MessageSummary>,
    now: ZonedDateTime,
    locale: Locale,
    swipe: SwipeHandlers,
    onOpenMessage: (Long) -> Unit,
    onOpenThread: (Long, String) -> Unit,
    state: MessageListState,
    selection: SelectionHandlers,
    accountLabels: Map<Long, String>,
    openMessageIds: Set<Long>,
    openThreadIds: Set<Long>,
) {
    val single = byId[thread.newestMessageId]?.takeIf { thread.messageCount <= 1u }
    // The conversation's count and newest message when it was swiped: one swiped away as a single message that
    // gets a reply comes back at once, as switching to a conversation row did before one swipe served both
    // (#1772 review). A reply can also take the archived message's place, at the same count (#1772 self-review).
    var swipedAt by remember(thread.threadId) { mutableStateOf<Pair<UInt, Long>?>(null) }
    val count by rememberUpdatedState(thread.messageCount)
    val newest by rememberUpdatedState(thread.newestMessageId)
    // One swipe for the item, whichever row it shows: a conversation of one swiped away whose message left the
    // list before the conversation did turned into a conversation row for a moment, in a new swipe at rest, so
    // it showed again for a split second before it went (#1198).
    SwipeableRow(
        right = swipe.right,
        left = swipe.left,
        a11yLabel = { if (single != null) swipeA11yLabel(it, single) else threadSwipeA11yLabel(it, thread) },
        onSwipe = {
            swipedAt = thread.messageCount to thread.newestMessageId
            if (single != null) swipe.onSwipe(single, it) else swipe.onSwipeThread(thread, it)
        },
        backNow = { swipedAt?.let { (n, id) -> n <= 1u && (count > 1u || newest != id) } == true },
        // Whichever row it shows now: only a conversation's swipe sets it, and a row that changed while asked
        // must stay away (#1198 self-review).
        keepAway = { state.deleteForGoodThread == thread.threadId },
    ) { actions ->
        if (single != null) {
            MessageRow(
                message = single,
                now = now,
                locale = locale,
                modifier = Modifier.selectable(single.id, state, selection, onOpenMessage, actions),
                selecting = state.selecting,
                selected = single.id in state.selectedMessages,
                onAvatarClick = { selection.onToggleMessage(single.id) },
                accountLabel = accountLabels[single.accountId],
                // By its conversation too, as the list finds the row to follow (#2336 self-review).
                current = isCurrentThread(thread, openMessageIds, openThreadIds),
            )
        } else {
            ThreadRow(
                thread = thread,
                newest = byId[thread.newestMessageId],
                now = now,
                locale = locale,
                onClick = {
                    when {
                        state.selecting -> selection.onToggleThread(thread.threadId)
                        thread.messageCount <= 1u -> onOpenMessage(thread.newestMessageId)
                        else -> onOpenThread(thread.threadId, thread.subject)
                    }
                },
                modifier =
                    Modifier.selectionSemantics(
                        RowTarget.Thread(thread.threadId),
                        state.selecting,
                        selection,
                        actions,
                    ),
                selecting = state.selecting,
                selected = thread.threadId in state.selectedThreads,
                onAvatarClick = { selection.onToggleThread(thread.threadId) },
                current = isCurrentThread(thread, openMessageIds, openThreadIds),
            )
        }
    }
    RowDivider()
}

/**
 * A message row's taps: open it, or while selecting toggle it (M4-14). A long-press, which selects it, and
 * a drag after it belong to the list ([dragToSelect], #554).
 */
@Composable
private fun Modifier.selectable(
    messageId: Long,
    state: MessageListState,
    selection: SelectionHandlers,
    onOpenMessage: (Long) -> Unit,
    swipeActions: List<CustomAccessibilityAction>,
): Modifier =
    clickable { if (state.selecting) selection.onToggleMessage(messageId) else onOpenMessage(messageId) }
        .selectionSemantics(RowTarget.Message(messageId), state.selecting, selection, swipeActions)

/**
 * What TalkBack offers a row for selection (#554), since the long-press and drag are the list's: "Select"
 * as its long-press action before selection starts, then "Select to here", which selects every row from
 * the one last tapped to this one. The row's [swipeActions] go in the same list (#1459): a node keeps only
 * the last `customActions` written to it.
 */
@Composable
private fun Modifier.selectionSemantics(
    target: RowTarget,
    selecting: Boolean,
    selection: SelectionHandlers,
    swipeActions: List<CustomAccessibilityAction>,
): Modifier {
    val select = stringResource(R.string.message_select)
    val selectToHere = stringResource(R.string.message_select_to_here)
    return semantics {
        val toHere =
            if (selecting) {
                listOf(
                    CustomAccessibilityAction(selectToHere) {
                        selection.onSelectTo(target)
                        true
                    },
                )
            } else {
                emptyList()
            }
        val actions = swipeActions + toHere
        if (actions.isNotEmpty()) customActions = actions
        if (!selecting) {
            onLongClick(select) {
                when (target) {
                    is RowTarget.Message -> selection.onToggleMessage(target.id)
                    is RowTarget.Thread -> selection.onToggleThread(target.id)
                }
                true
            }
        }
    }
}

@Composable
private fun RowDivider() {
    HorizontalDivider(
        modifier = Modifier.padding(start = 24.dp),
        color = MaterialTheme.colorScheme.outlineVariant,
    )
}

/** The current time, updated each minute so "today" and times stay right while the screen is open. */
@Composable
internal fun currentMinute() =
    produceState(ZonedDateTime.now()) {
        while (true) {
            val seconds = value.second
            delay((60 - seconds) * 1_000L)
            value = ZonedDateTime.now()
        }
    }

/** Fills the space and stays scrollable, so pull-to-refresh also works on an empty list. */
@Composable
private fun Centered(content: @Composable () -> Unit) {
    LazyColumn(modifier = Modifier.fillMaxSize()) {
        item {
            Box(modifier = Modifier.fillParentMaxSize().padding(24.dp), contentAlignment = Alignment.Center) {
                content()
            }
        }
    }
}

internal fun errorText(kind: SyncErrorKind): Int =
    when (kind) {
        SyncErrorKind.NETWORK -> R.string.sync_error_network
        SyncErrorKind.TLS -> R.string.sync_error_tls
        SyncErrorKind.AUTH -> R.string.sync_error_auth
        SyncErrorKind.SIGN_IN_AGAIN -> R.string.sync_error_sign_in_again
        SyncErrorKind.LOGIN_DISABLED -> R.string.sync_error_login_disabled
        SyncErrorKind.ACCOUNT_REFUSED -> R.string.sync_error_account_refused
        SyncErrorKind.PROTOCOL -> R.string.sync_error_protocol
        SyncErrorKind.TIMEOUT -> R.string.sync_error_timeout
        SyncErrorKind.STORAGE -> R.string.sync_error_storage
        SyncErrorKind.NOT_FOUND -> R.string.sync_error_not_found
        SyncErrorKind.MESSAGE_GONE -> R.string.sync_error_message_gone
        SyncErrorKind.MESSAGE_MOVED -> R.string.sync_error_message_moved
        SyncErrorKind.MESSAGE_IN_TRASH -> R.string.sync_error_message_in_trash
        SyncErrorKind.MESSAGE_IN_SPAM -> R.string.sync_error_message_in_spam
        SyncErrorKind.DOWNLOAD_REFUSED -> R.string.sync_error_download_refused
        SyncErrorKind.NO_BODY -> R.string.sync_error_no_body
        SyncErrorKind.FOLDER_RESET, SyncErrorKind.FOLDER_RESET_UNFINISHED -> R.string.sync_error_folder_reset
        SyncErrorKind.BUSY -> R.string.sync_error_busy
    }

/**
 * Shows [offer]: "Archived · Undo", "Deleted · Undo", "Blocked ann@example.org · Undo" or "3 archived · Undo" for [timeLeftMs] at most; true
 * if Undo was tapped.
 */
internal suspend fun showListUndo(
    snackbar: SnackbarHostState,
    resources: Resources,
    offer: ListUndoOffer,
    timeLeftMs: Long,
): Boolean {
    val blocked = offer.blocked
    val text =
        when {
            blocked != null -> blockedText(resources, blocked)
            offer is UndoOffer ->
                resources.getString(
                    if (offer.action == SwipeAction.DELETE) R.string.swipe_deleted else R.string.swipe_archived,
                )
            else -> {
                offer as BulkUndoOffer
                val count = offer.messageIds.size
                resources.getQuantityString(bulkUndoLabel(offer.kind), count, count)
            }
        }
    return snackbar.showUndo(text, resources.getString(R.string.undo_send_undo), timeLeftMs, offer)
}

/** Whether swiping [action] takes the message out of the list it's in (archive, delete). */
internal fun swipeRemovesRow(action: SwipeAction): Boolean =
    action == SwipeAction.ARCHIVE || action == SwipeAction.DELETE

/** How long a row swiped away waits for the list to drop it before it comes back: the action didn't take. */
internal const val SWIPE_REMOVE_TIMEOUT_MS = 3_000L

/**
 * A row that runs the swipe settings' actions, with the same actions in TalkBack's actions menu. [content]
 * gets them and puts them on the row's own node, the one TalkBack focuses (its click, or for Settings'
 * sample its description), with [swipeActions] or in one list with its other actions: on this wrapper,
 * which TalkBack never focuses, nobody could reach them (#1459). A row that isn't at rest offers none. The list
 * changes when the core says so, never by itself. A row swiped to archive or delete stays swiped away until
 * then, and the rows below close the gap ([animateItem]); it used to spring back first and then vanish in
 * one frame (#341). If the list keeps it (the action failed), it comes back after [SWIPE_REMOVE_TIMEOUT_MS].
 * Other actions (read, flag, move) spring back at once: the row stays.
 */
@Composable
internal fun SwipeableRow(
    right: SwipeAction,
    left: SwipeAction,
    /** TalkBack's label for an action on this row. */
    a11yLabel: (SwipeAction) -> Int,
    onSwipe: (SwipeAction) -> Unit,
    /** Whether an action takes the row out of its list, so it stays swiped away until the list drops it. */
    removesRow: (SwipeAction) -> Boolean = ::swipeRemovesRow,
    /** While true, a row swiped away stays away past [SWIPE_REMOVE_TIMEOUT_MS]: a question about it is open (#579). */
    keepAway: () -> Boolean = { false },
    /** When true, a row swiped away comes back before [SWIPE_REMOVE_TIMEOUT_MS], unless [keepAway] holds it. */
    backNow: () -> Boolean = { false },
    /**
     * For Settings' sample row (#553): when set, a swipe reports its direction (`true` for start to end)
     * instead of running [onSwipe], the row always springs straight back, and TalkBack gets one action per
     * direction labelled by [directionLabel], even when both directions have the same action.
     */
    onSwipeToward: ((startToEnd: Boolean) -> Unit)? = null,
    directionLabel: ((startToEnd: Boolean) -> String)? = null,
    /**
     * Told when a swipe that takes the row out of its list is on its way (true, from the release past the
     * threshold, while the dismiss animation plays, before [onSwipe] runs) and when it is not (false) (#1870).
     */
    onLeaving: (Boolean) -> Unit = {},
    content: @Composable (swipeActions: List<CustomAccessibilityAction>) -> Unit,
) {
    // Not saved: material3's dismiss effect runs onDismiss whenever the state isn't Settled, so a row
    // restored mid-swipe (after rotation or process death) would run its action a second time (#466).
    // A row coming back always starts at rest.
    val threshold = SwipeToDismissBoxDefaults.positionalThreshold
    val state = remember { SwipeToDismissBoxState(SwipeToDismissBoxValue.Settled, threshold) }
    val scope = rememberCoroutineScope()
    val resources = LocalResources.current
    // TalkBack's actions: (swipe direction, action, label). The same condition as a swipe's (onDismiss
    // below): with onSwipeToward set, TalkBack never runs a mail action either (#594 review).
    val offered =
        if (onSwipeToward != null) {
            listOf(true to right, false to left)
                .filter { it.second != SwipeAction.NONE }
                .map { (startToEnd, action) ->
                    val label = directionLabel?.invoke(startToEnd) ?: resources.getString(a11yLabel(action))
                    Triple(startToEnd, action, label)
                }
        } else {
            listOf(right, left).distinct().filter { it != SwipeAction.NONE }.map { action ->
                Triple(action == right, action, resources.getString(a11yLabel(action)))
            }
        }
    // SwipeToDismissBox keys its dismiss effect on this callback as well as on the settled value, so a
    // new lambda on every recomposition runs the action again. A read or flag swipe changes the row,
    // the row recomposes while it is still springing back, and the action ran again: the message
    // flipped read, unread, read… and each run restarted the spring from rest, so the row crawled back
    // over seconds (#368). One callback for the row's lifetime, reading the latest actions and handler
    // (which holds the latest message or conversation).
    val currentRight by rememberUpdatedState(right)
    val currentLeft by rememberUpdatedState(left)
    val currentOnSwipe by rememberUpdatedState(onSwipe)
    val currentRemovesRow by rememberUpdatedState(removesRow)
    val currentKeepAway by rememberUpdatedState(keepAway)
    val currentBackNow by rememberUpdatedState(backNow)
    val currentOnSwipeToward by rememberUpdatedState(onSwipeToward)
    val currentOnLeaving by rememberUpdatedState(onLeaving)
    // A finger on the row (watched, never consumed): the dismiss target flips as the drag passes the threshold, but
    // the row only leaves once released (#1870).
    var pressed by remember { mutableStateOf(false) }
    LaunchedEffect(state) {
        snapshotFlow {
            if (pressed) return@snapshotFlow false
            val action =
                when (state.targetValue) {
                    SwipeToDismissBoxValue.StartToEnd -> currentRight
                    SwipeToDismissBoxValue.EndToStart -> currentLeft
                    SwipeToDismissBoxValue.Settled -> SwipeAction.NONE
                }
            currentOnSwipeToward == null && currentRemovesRow(action)
        }.collectLatest { leaving ->
            // Told two frames late: a fling back after the threshold clears `pressed` before the settle picks its
            // target, which would say "leaving" for a frame and hide the body (#2870). A target that is back at rest
            // by then cancels this one.
            if (leaving) {
                withFrameNanos {}
                withFrameNanos {}
            }
            currentOnLeaving(leaving)
        }
    }
    // Kept while the labels are, so [content] gets the same list and an unchanged row skips
    // recomposing; each action calls the latest handler. Like a swipe (gesturesEnabled below), only a row
    // at rest runs one: a row swiped away to archive or delete, waiting for the list to drop it or for its
    // question's answer, would otherwise run it a second time (#1459 review).
    val actions =
        remember(offered, state) {
            offered.map { (startToEnd, action, label) ->
                CustomAccessibilityAction(label) {
                    if (!state.atRest()) return@CustomAccessibilityAction false
                    val toward = currentOnSwipeToward
                    if (toward != null) toward(startToEnd) else currentOnSwipe(action)
                    true
                }
            }
        }
    val atRest = state.atRest()
    val onDismiss: (SwipeToDismissBoxValue) -> Unit =
        remember(state, scope) {
            { value ->
                val startToEnd = value == SwipeToDismissBoxValue.StartToEnd
                val action = if (startToEnd) currentRight else currentLeft
                val toward = currentOnSwipeToward
                if (toward != null) toward(startToEnd) else currentOnSwipe(action)
                scope.launch {
                    if (toward == null && currentRemovesRow(action)) {
                        // Back as soon as an open question about it is answered with Cancel (#882 review), or
                        // [backNow] says so, else after the timeout, and never while a question is still open.
                        withTimeoutOrNull(SWIPE_REMOVE_TIMEOUT_MS) {
                            var asked = false
                            snapshotFlow { currentKeepAway() to currentBackNow() }.first { (away, back) ->
                                if (away) asked = true
                                !away && (asked || back)
                            }
                        }
                        snapshotFlow { currentKeepAway() }.first { !it }
                    }
                    state.reset()
                }
            }
        }
    SwipeToDismissBox(
        state = state,
        modifier =
            Modifier.pointerInput(Unit) {
                awaitPointerEventScope {
                    while (true) {
                        val event = awaitPointerEvent(PointerEventPass.Initial)
                        pressed = event.changes.any { it.pressed }
                    }
                }
            },
        enableDismissFromStartToEnd = right != SwipeAction.NONE,
        enableDismissFromEndToStart = left != SwipeAction.NONE,
        // Only a row at rest takes a swipe. material3 1.5.0 already disables dragging until the state is
        // Settled; this only says so here, in case a later version stops doing it: a swipe caught mid-reset
        // would settle at the same value, run nothing, and leave the row swiped away for good (#368, #369 review).
        gesturesEnabled = state.settledValue == SwipeToDismissBoxValue.Settled,
        onDismiss = onDismiss,
        backgroundContent = {
            val action =
                when (state.dismissDirection) {
                    SwipeToDismissBoxValue.StartToEnd -> right
                    SwipeToDismissBoxValue.EndToStart -> left
                    SwipeToDismissBoxValue.Settled -> SwipeAction.NONE
                }
            SwipeBackground(action, state.dismissDirection)
        },
    ) {
        Surface(color = MaterialTheme.colorScheme.surface) { content(if (atRest) actions else emptyList()) }
    }
}

/**
 * Neither swiped away nor on its way there: [SwipeToDismissBoxState.settledValue] still says Settled while a
 * swipe's dismiss animation plays, before its action runs (#1459 review).
 */
private fun SwipeToDismissBoxState.atRest(): Boolean =
    settledValue == SwipeToDismissBoxValue.Settled && targetValue == SwipeToDismissBoxValue.Settled

/** A row's swipe actions on its own node (#1459); none leaves the node without a `customActions` key. */
internal fun Modifier.swipeActions(actions: List<CustomAccessibilityAction>): Modifier =
    if (actions.isEmpty()) this else semantics { customActions = actions }

@Composable
private fun SwipeBackground(
    action: SwipeAction,
    direction: SwipeToDismissBoxValue,
) {
    if (action == SwipeAction.NONE) return
    val destructive = action == SwipeAction.DELETE
    val colors = MaterialTheme.colorScheme
    val container = if (destructive) colors.errorContainer else colors.secondaryContainer
    val onContainer = if (destructive) colors.onErrorContainer else colors.onSecondaryContainer
    Box(
        Modifier
            .fillMaxSize()
            .background(container)
            .padding(horizontal = 24.dp),
        contentAlignment =
            if (direction == SwipeToDismissBoxValue.StartToEnd) Alignment.CenterStart else Alignment.CenterEnd,
    ) {
        Icon(
            painter = painterResource(swipeIcon(action)),
            contentDescription = null,
            tint = onContainer,
            modifier = Modifier.testTag(swipeIconTag(action)),
        )
    }
}

/** The tag of a swipe background's icon, for tests. */
internal fun swipeIconTag(action: SwipeAction): String = "swipe-icon-${action.name}"

private fun swipeIcon(action: SwipeAction): Int =
    when (action) {
        SwipeAction.ARCHIVE -> R.drawable.ic_mc_archive
        SwipeAction.DELETE -> R.drawable.ic_mc_trash
        SwipeAction.READ_UNREAD -> R.drawable.ic_mc_mail
        SwipeAction.FLAG -> R.drawable.ic_mc_star
        SwipeAction.MOVE, SwipeAction.NONE -> R.drawable.ic_mc_folder
    }

/**
 * What TalkBack offers for [action] on a conversation row: read and flag go by the row, as the swipe
 * does (#552).
 */
internal fun threadSwipeA11yLabel(
    action: SwipeAction,
    thread: ThreadSummary,
): Int =
    when (action) {
        SwipeAction.ARCHIVE -> R.string.message_archive
        SwipeAction.DELETE -> R.string.message_delete
        SwipeAction.READ_UNREAD ->
            if (thread.unreadCount > 0u) R.string.message_mark_read else R.string.message_mark_unread
        SwipeAction.FLAG -> if (thread.isFlagged) R.string.message_unflag else R.string.message_flag
        SwipeAction.MOVE -> R.string.message_move
        SwipeAction.NONE -> R.string.swipe_none
    }

/** What TalkBack offers for [action] on [message], e.g. "Mark as unread" for a read one. */
internal fun swipeA11yLabel(
    action: SwipeAction,
    message: MessageSummary,
): Int =
    when (action) {
        SwipeAction.ARCHIVE -> R.string.message_archive
        SwipeAction.DELETE -> R.string.message_delete
        SwipeAction.READ_UNREAD -> if (message.isSeen) R.string.message_mark_unread else R.string.message_mark_read
        SwipeAction.FLAG -> if (message.isFlagged) R.string.message_unflag else R.string.message_flag
        SwipeAction.MOVE -> R.string.message_move
        SwipeAction.NONE -> R.string.swipe_none
    }

/**
 * A date header slides with the rows when one above it leaves or comes back (#1010), but never fades in or out,
 * and doesn't slide while it is pinned over a later row or pushing the pinned one off the top (they'd part
 * company). The animation stays attached throughout, with only its placement turned off, so a slide in progress
 * isn't cut off when pinning changes (#1036 review).
 */
@Composable
private fun LazyItemScope.slidingHeader(
    listState: LazyListState,
    key: Any,
): Modifier {
    val still by remember(listState, key) {
        derivedStateOf {
            val items = listState.layoutInfo.visibleItemsInfo
            val first = listState.firstVisibleItemIndex
            val me = items.firstOrNull { it.key == key } ?: return@derivedStateOf false
            val pinned = items.lastOrNull { it.contentType == "header" && it.index < first }
            when {
                me.index < first -> true
                // The next header after a pinned one, while it pushes that one up.
                pinned != null -> {
                    val next = items.firstOrNull { it.contentType == "header" && it.index > pinned.index }
                    next?.key == key && me.offset < pinned.size
                }
                else -> false
            }
        }
    }
    return Modifier.animateItem(
        fadeInSpec = null,
        placementSpec = if (still) null else HEADER_SLIDE,
        fadeOutSpec = null,
    )
}

/** Compose's own placement spring for a lazy item, so headers move as the rows do. */
private val HEADER_SLIDE =
    spring(
        dampingRatio = Spring.DampingRatioNoBouncy,
        stiffness = Spring.StiffnessMediumLow,
        visibilityThreshold = IntOffset.VisibilityThreshold,
    )
