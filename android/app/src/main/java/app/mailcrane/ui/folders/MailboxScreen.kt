package app.mailcrane.ui.folders

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DrawerValue
import androidx.compose.material3.PermanentNavigationDrawer
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberDrawerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import app.mailcrane.NavLog
import app.mailcrane.R
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.UNIFIED_FOLDER_ID
import app.mailcrane.settings.AfterMoveAction
import app.mailcrane.settings.CreateRuleFromMessage
import app.mailcrane.settings.RuleDraft
import app.mailcrane.settings.RulesScreen
import app.mailcrane.settings.SettingsScreen
import app.mailcrane.settings.accountName
import app.mailcrane.ui.MailLayout
import app.mailcrane.ui.MailPanes
import app.mailcrane.ui.NoMessageSelected
import app.mailcrane.ui.account.SignInAgainBanners
import app.mailcrane.ui.compose.ComposePrefill
import app.mailcrane.ui.compose.DraftRequest
import app.mailcrane.ui.compose.LocalDraftsScreen
import app.mailcrane.ui.compose.OutboxScreen
import app.mailcrane.ui.compose.OutboxViewModel
import app.mailcrane.ui.compose.ReplyRequest
import app.mailcrane.ui.compose.SendingStrip
import app.mailcrane.ui.compose.nowSeconds
import app.mailcrane.ui.compose.sendingCount
import app.mailcrane.ui.conversation.ConversationScreen
import app.mailcrane.ui.mailLayoutFor
import app.mailcrane.ui.mailShortcuts
import app.mailcrane.ui.message.MessageScreen
import app.mailcrane.ui.messagelist.MessageListScreen
import app.mailcrane.ui.messagelist.accountLabels
import app.mailcrane.ui.messagelist.errorText
import app.mailcrane.ui.search.SearchScreen
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

/**
 * The mail of account [accountId]: the open folder's messages, with the folder drawer beside them.
 * The compose parameters are passed to [MessageListScreen].
 */
@Composable
fun MailboxScreen(
    accountId: Long,
    accounts: List<app.mailcrane.core.AccountSummary> = emptyList(),
    onSwitchAccount: (Long) -> Unit = {},
    /** Opens folder [Long] of account [Long] (#1856): "Go to" on a message of another account that was moved. */
    onOpenAccountFolder: (Long, Long) -> Unit = { _, _ -> },
    onAddAccount: () -> Unit = {},
    onRemoveAccount: (Long) -> Unit = {},
    onAccountsChanged: () -> Unit = {},
    /** A message to open now (from a widget, M4-11). */
    openMessageId: Long? = null,
    onMessageOpened: () -> Unit = {},
    /** Open the Unified Inbox first (M4-16); [onStartShown] once it is. */
    startInUnified: Boolean = false,
    /** Open this folder first ("Last used", #373); its inbox if the account no longer has it. */
    startFolderId: Long? = null,
    onStartShown: () -> Unit = {},
    /** The folder shown changed ([UNIFIED_FOLDER_ID] for the Unified Inbox), for "Last used" (M4-16). */
    onFolderShown: (Long) -> Unit = {},
    onCompose: (() -> Unit)? = null,
    composeFabModifier: Modifier = Modifier,
    notice: String? = null,
    onNoticeShown: () -> Unit = {},
    onReply: (ReplyRequest) -> Unit = {},
    onOpenDraft: (DraftRequest) -> Unit = {},
    onComposeTo: (ComposePrefill) -> Unit = {},
    viewModel: FolderDrawerViewModel =
        hiltViewModel<FolderDrawerViewModel, FolderDrawerViewModel.Factory>(
            key = "folders-$accountId",
            // The start destination is part of the first state (#373 QA): All inboxes never shows the inbox
            // first and can't lose to it.
            creationCallback = { factory ->
                factory.create(accountId, if (startInUnified) UNIFIED_FOLDER_ID else startFolderId)
            },
        ),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    // "Open the app on" (M4-16): the Unified Inbox or the folder shown last at start, once. A new view model
    // already starts there; this covers one kept from before.
    LaunchedEffect(startInUnified, startFolderId) {
        if (startInUnified) {
            viewModel.select(UNIFIED_FOLDER_ID)
            onStartShown()
        } else if (startFolderId != null) {
            viewModel.startIn(startFolderId)
            onStartShown()
        }
    }
    val folderShown by rememberUpdatedState(onFolderShown)
    LaunchedEffect(state.selectedFolderId) { state.selectedFolderId?.let { folderShown(it) } }
    val selected = state.selected
    val loadError = state.loadError
    // Debug builds: whether an open request reaches the mailbox, and in which state (#926), ids only.
    LaunchedEffect(openMessageId) {
        if (openMessageId != null) {
            val folder = selected?.id
            NavLog.event("open request in mailbox: message $openMessageId, folder $folder, error ${loadError != null}")
        }
    }
    when {
        selected != null -> {
            // The open message is kept here until there is app-wide navigation. The list keeps its
            // scroll position while a message is open.
            // Debug builds log each change with where it came from (#828).
            var openMessage by NavLog.logged(rememberSaveable { mutableStateOf<Long?>(null) }, "message") { it }
            // Where the open message was opened from, recorded with each opening (#372 review, #580): search
            // isn't a list to step through; J/K steps through the conversation it was opened from, and through
            // the folder list otherwise, even beside a conversation (#1317).
            var openedFrom by rememberSaveable { mutableStateOf(OpenedFrom.LIST) }
            val saved = rememberSaveableStateHolder()
            var showSettings by rememberSaveable { mutableStateOf(false) }
            // The Rules screen (M4-09), opened from a message; Settings opens each account's from its page.
            var showRules by rememberSaveable { mutableStateOf(false) }
            // The account the Rules screen belongs to (#1856): the open message's own, which isn't the screen's for
            // one opened from a search of every account or All inboxes. Kept with the sender across a rotation.
            var ruleAccount by rememberSaveable { mutableStateOf<Long?>(null) }
            // Named on its top bar (#500).
            val rulesAccount = accounts.firstOrNull { it.id == (ruleAccount ?: accountId) }?.let(::accountName)
            // All inboxes names each row's account by its address, found by the row's account id (#1420).
            val accountLabels = remember(accounts) { accountLabels(accounts) }
            var ruleFrom by rememberSaveable { mutableStateOf<RuleDraft?>(null) }
            // The message "Create rule" was tapped on: its quick sheet shows while this is set (#2334).
            var ruleMessage by rememberSaveable { mutableStateOf<Long?>(null) }
            // The open message it was asked on (#2860 review): another one opened, or none, closes the sheet.
            var ruleOpenedOn by rememberSaveable { mutableStateOf<Long?>(null) }
            val ruleSnackbar = remember { SnackbarHostState() }
            val ruleScope = rememberCoroutineScope()
            val resources = LocalResources.current
            var showDrafts by rememberSaveable { mutableStateOf(false) }
            var showOutbox by rememberSaveable { mutableStateOf(false) }
            var showManageFolders by rememberSaveable { mutableStateOf(false) }
            var showSearch by rememberSaveable { mutableStateOf(false) }
            // Each tap on search is a new opening; coming back from a result isn't (#481 review).
            var searchOpenings by rememberSaveable { mutableIntStateOf(0) }
            // An open conversation (M4-02): its thread id, title and the folder whose row opened it (#2150): its
            // Trash or Spam conversation shows that folder's messages. None from the Unified Inbox.
            var openThread by
                NavLog.logged(rememberSaveable { mutableStateOf<Triple<Long, String, Long?>?>(null) }, "thread") {
                    it?.first
                }
            // Next and previous message (J/K, ↓/↑) follow the order the list shows.
            var listOrder by remember { mutableStateOf<List<Long>>(emptyList()) }
            // The open conversation's messages, oldest first, for "After deleting or moving" (M4-15) and J/K (#1317).
            // Kept across a rotation: in one pane the conversation isn't shown under an open message, so it can't
            // report its order again, and J/K would find none (#1317 self-review).
            var threadOrder by rememberSaveable(stateSaver = idListSaver) { mutableStateOf<List<Long>>(emptyList()) }
            // The conversation [threadOrder] came from: another one opened since hasn't reported its order yet, and
            // J/K must not step through the old one's (#1317 self-review).
            var threadOrderOf by rememberSaveable { mutableStateOf<Long?>(null) }
            // A J/K step in a conversation still being looked up (#1317 review): the next press steps on from it.
            var pendingStep by remember { mutableStateOf<Step?>(null) }
            // From a notification or the widget (#926): in its own folder, the inbox (both only show inbox mail),
            // so Back lands on that list and J/K steps through it, not whatever folder was open (#641 review). The
            // inbox is chosen once per request ([openRequestStep]), so the user can change folder while it is
            // pending; the request is cleared once the message is on screen (in `detail`). Message 0: just the
            // inbox (a notification group's summary). Placed before the screens below return early, so a request
            // closes them, and search and an open conversation, rather than waiting behind them (#934 review).
            var routedFor by rememberSaveable { mutableStateOf<Long?>(null) }
            val toTheList = {
                showSettings = false
                showRules = false
                ruleFrom = null
                ruleAccount = null
                ruleMessage = null
                showDrafts = false
                showOutbox = false
                showManageFolders = false
                showSearch = false
                openThread = null
            }
            // A conversation and the search results keep their scroll position while a message is open over
            // them (#1312); when they close, that state goes.
            ForgetClosedState(saved, openThread?.let { "thread-${it.first}" })
            ForgetClosedState(saved, if (showSearch) SEARCH_KEY else null)
            // Looking up the neighbour to open after a move (#514). Any message opened meanwhile wins over it,
            // even the same one again (#566 review), and so does a tap still being looked up (#1245 review).
            val leaving = rememberCoroutineScope()
            var leaveJob by remember { mutableStateOf<Job?>(null) }
            // A tapped message: read, or edited in compose when it is a draft, from a folder's list, search, a
            // conversation or All inboxes (#1043). A newer tap cancels a lookup still running, so the last tap wins.
            val opening = rememberCoroutineScope()
            var openJob by remember { mutableStateOf<Job?>(null) }
            val shownFolder by rememberUpdatedState(selected.id)
            val shownAccount by rememberUpdatedState(accountId)
            // What the screen shows. A tap whose lookup ends after the user went elsewhere is dropped
            // ([tapStillApplies], #1245 review).
            val place = {
                TapPlace(
                    accountId = shownAccount,
                    folderId = shownFolder,
                    search = searchOpenings.takeIf { showSearch },
                    threadId = openThread?.first,
                    openMessage = openMessage,
                    covered = showSettings || showRules || showDrafts || showOutbox || showManageFolders,
                )
            }
            val openFrom: (Long, OpenedFrom) -> Unit = { id, from ->
                leaveJob?.cancel()
                openJob?.cancel()
                val tappedIn = place()
                openJob =
                    opening.launch {
                        val next = viewModel.opening(id, from)
                        if (!tapStillApplies(tappedIn, place())) return@launch
                        when (next) {
                            is MessageOpening.Edit -> onOpenDraft(next.request)
                            is MessageOpening.Read -> {
                                openedFrom = from
                                openMessage = next.messageId
                            }
                        }
                    }
            }
            LaunchedEffect(openMessageId, selected.id) {
                val requested = openMessageId
                if (requested == null) {
                    routedFor = null
                    return@LaunchedEffect
                }
                val routed = routedFor == requested
                when (val step = openRequestStep(requested, routed, selected, state.folders, openMessage)) {
                    is OpenStep.SelectFolder -> {
                        routedFor = requested
                        toTheList()
                        openMessage = null
                        // The old folder's order isn't the inbox's: J/K wait for the inbox list (#934 review).
                        listOrder = emptyList()
                        threadOrder = emptyList()
                        viewModel.select(step.folderId)
                    }
                    OpenStep.Open -> {
                        routedFor = requested
                        toTheList()
                        openedFrom = OpenedFrom.LIST
                        openMessage = requested
                    }
                    OpenStep.Done -> {
                        if (requested <= 0) {
                            toTheList()
                            openMessage = null
                        }
                        onMessageOpened()
                    }
                }
            }
            // An Undo a conversation handed over as it closed, for the list to show (#571).
            if (showManageFolders) {
                BackHandler { showManageFolders = false }
                ManageFoldersScreen(
                    accountId = accountId,
                    onBack = { showManageFolders = false },
                    // Names whose folders these are (#396).
                    accountEmail = accounts.firstOrNull { it.id == accountId }?.email,
                )
                return
            }
            if (showOutbox) {
                BackHandler { showOutbox = false }
                OutboxScreen(
                    accountId = accountId,
                    onEdit = { onOpenDraft(DraftRequest(draftId = it)) },
                    onBack = { showOutbox = false },
                )
                return
            }
            if (showDrafts) {
                BackHandler { showDrafts = false }
                LocalDraftsScreen(
                    accountId = accountId,
                    onOpen = { onOpenDraft(DraftRequest(draftId = it)) },
                    onBack = { showDrafts = false },
                )
                return
            }
            if (showRules) {
                val close = {
                    showRules = false
                    ruleFrom = null
                    ruleAccount = null
                }
                BackHandler { close() }
                RulesScreen(
                    accountId = ruleAccount ?: accountId,
                    onBack = close,
                    startWith = ruleFrom,
                    accountName = rulesAccount,
                )
                return
            }
            if (showSettings) {
                BackHandler { showSettings = false }
                SettingsScreen(
                    onBack = { showSettings = false },
                    accounts = accounts,
                    onAddAccount = onAddAccount,
                    onRemoveAccount = onRemoveAccount,
                    onAccountsChanged = onAccountsChanged,
                )
                return
            }
            val messageId = openMessage
            // Here, before any screen returns early, so a notification's message or a leave closes it in every
            // layout; a rotation keeps both (#2860 review).
            LaunchedEffect(messageId) { if (ruleOpenedOn != messageId) ruleMessage = null }
            // The message the open screen shows: the copy once it followed a move (#1025).
            var shownId by remember(messageId) { mutableStateOf(messageId) }
            val layout = mailLayoutFor(LocalConfiguration.current.screenWidthDp.dp)
            // The list it was opened from and its neighbours there, taken when it opened: by id, and from that
            // list even if another one is shown later (#372 review). Opening the same message from elsewhere
            // (search, after the list) takes them again (#514).
            val openThreadOrder = threadOrder.takeIf { threadOrderOf == openThread?.first }.orEmpty()
            val origin =
                remember(messageId, openedFrom) {
                    originOf(
                        messageId,
                        openedFrom,
                        state.selectedFolderId,
                        openThread?.first,
                        listOrder,
                        openThreadOrder,
                    )
                }
            val neighbours = origin?.let { neighboursIn(it.order, messageId) }
            LaunchedEffect(messageId) { if (messageId != null) leaveJob?.cancel() }
            val afterMove: AfterMoveViewModel = hiltViewModel()
            val openMessageAt: (Int) -> Unit = { delta ->
                // From the message shown (the copy after a followed move) or the one opened (#1025), through the
                // conversation it was opened from while that is still open, else the folder list (#1317). Both
                // layouts come here.
                // From a step still being looked up, if any, so a quick second J goes one further (#1317 review).
                val pending = pendingStep
                val position =
                    if (pending == null) {
                        StepPosition(
                            shownId,
                            messageId,
                            openedFrom,
                            openThread?.first,
                            state.selectedFolderId,
                            searchShown = showSearch,
                        )
                    } else {
                        StepPosition(
                            pending.messageId,
                            pending.messageId,
                            pending.from,
                            openThread?.first,
                            state.selectedFolderId,
                            searchShown = showSearch,
                        )
                    }
                val stepOrigin = origin.takeIf { pending == null }
                val stepNeighbours = neighbours.takeIf { pending == null }
                val next = stepTarget(position, stepOrigin, stepNeighbours, listOrder, openThreadOrder, delta)
                when {
                    next == null -> Unit
                    // In a conversation, looked up as a tap is: its draft opens in compose (#1317 review).
                    next.from == OpenedFrom.THREAD -> {
                        leaveJob?.cancel()
                        openJob?.cancel()
                        pendingStep = next
                        val steppedIn = place()
                        openJob =
                            opening.launch {
                                try {
                                    openThreadStep(
                                        next,
                                        lookup = { id, from -> viewModel.opening(id, from) },
                                        stillApplies = { tapStillApplies(steppedIn, place()) },
                                        show = {
                                            openedFrom = it.from
                                            openMessage = it.messageId
                                        },
                                        edit = onOpenDraft,
                                    )
                                } finally {
                                    if (pendingStep === next) pendingStep = null
                                }
                            }
                    }
                    else -> {
                        if (pending != null) openJob?.cancel()
                        openedFrom = next.from
                        openMessage = next.messageId
                    }
                }
            }
            val detail: @Composable () -> Unit = {
                if (messageId != null) {
                    // On screen now: the open request is done (#926).
                    val requested by rememberUpdatedState(openMessageId)
                    val opened by rememberUpdatedState(onMessageOpened)
                    LaunchedEffect(messageId, requested) { if (messageId == requested) opened() }
                    Box(Modifier.fillMaxSize()) {
                        MessageScreen(
                            messageId = messageId,
                            onBack = { openMessage = null },
                            folders = state.folders,
                            accountId = accountId,
                            onShownId = { shownId = it },
                            onOpenAccountFolder = { account, id ->
                                // Another account's folder (#1856): out of search and the list orders, as below, then
                                // that account opens with the folder.
                                toTheList()
                                listOrder = emptyList()
                                threadOrder = emptyList()
                                openMessage = null
                                onOpenAccountFolder(account, id)
                            },
                            // The message moved to a folder it can't be opened from yet: show that folder (#979).
                            onOpenFolder = { id ->
                                // Out of search (the usual way to a stale hit) too, or it'd show the results again (#979
                                // self-review).
                                toTheList()
                                // The old folder's order isn't the new one's: J/K wait for its list (#1107 review, as
                                // #934's notification path does).
                                listOrder = emptyList()
                                threadOrder = emptyList()
                                viewModel.select(id)
                                openMessage = null
                            },
                            onLeft = { acted ->
                                // One pane, the lists aren't shown while a message is open, so their orders aren't
                                // refreshed: drop the message from them, or J/K could open it again (#372 review).
                                // Both ids: the one acted on (the copy, after a followed move) and the opened one, a
                                // stale row by then; J/K must never open the copy now in Trash (#1025, #566).
                                listOrder = withoutLeft(listOrder, messageId, acted)
                                threadOrder = withoutLeft(threadOrder, messageId, acted)
                                // Closed at once, so a second tap can't act on it again while the list is read: a
                                // second Delete would delete its copy in Trash for good (#566 review).
                                openMessage = null
                                leaveJob?.cancel()
                                leaveJob =
                                    leaving.launch {
                                        // The neighbour only if the list it came from still holds it now (#514).
                                        // Read when it's needed, not a default from before the setting loaded (#654).
                                        val action = afterMove.action()
                                        val candidates = listOfNotNull(neighbours?.previous, neighbours?.next)
                                        // Nothing to ask when no neighbour could open (#641 review).
                                        val asks = candidates.isNotEmpty() && action != AfterMoveAction.LIST
                                        val now =
                                            if (asks) {
                                                origin
                                                    ?.let {
                                                        viewModel.idsNow(
                                                            it,
                                                            candidates,
                                                        )
                                                    }.orEmpty()
                                            } else {
                                                emptyList()
                                            }
                                        val next = messageAfterLeaving(neighbours, action, now)
                                        // Nothing opened meanwhile: opening any message cancels this job.
                                        if (openMessage == null) openMessage = next
                                    }
                            },
                            onReply = onReply,
                            onComposeTo = onComposeTo,
                            accounts = accounts,
                            foldersOf = viewModel::foldersFlow,
                            onCreateRule = { id ->
                                ruleMessage = id
                                ruleOpenedOn = messageId
                            },
                        )
                        ruleMessage?.takeIf { ruleOpenedOn == messageId }?.let { forMessage ->
                            CreateRuleFromMessage(
                                messageId = forMessage,
                                onClose = { note ->
                                    ruleMessage = null
                                    note?.let { (res, n) ->
                                        ruleScope.launch {
                                            ruleSnackbar.showSnackbar(
                                                if (n >= 0) {
                                                    resources.getQuantityString(res, n, n)
                                                } else {
                                                    resources.getString(res)
                                                },
                                            )
                                        }
                                    }
                                },
                                onMore = { account, draft ->
                                    ruleAccount = account
                                    ruleFrom = draft
                                    ruleMessage = null
                                    showRules = true
                                },
                            )
                        }
                        // Not in a Scaffold, so it keeps clear of the navigation bar itself (#2860 QA).
                        SnackbarHost(
                            ruleSnackbar,
                            Modifier
                                .align(Alignment.BottomCenter)
                                .windowInsetsPadding(
                                    WindowInsets.safeDrawing.only(
                                        WindowInsetsSides.Bottom + WindowInsetsSides.Horizontal,
                                    ),
                                ),
                        )
                    }
                } else {
                    // No message is open, so none can be asked about (#2334).
                    LaunchedEffect(Unit) { ruleMessage = null }
                    NoMessageSelected()
                }
            }
            if (layout == MailLayout.ONE_PANE) {
                if (showSearch && messageId == null) {
                    BackHandler { showSearch = false }
                    saved.SaveableStateProvider(SEARCH_KEY) {
                        SearchScreen(
                            accountId = accountId,
                            folderId = selected.id,
                            onOpenMessage = { openFrom(it, OpenedFrom.SEARCH) },
                            onBack = { showSearch = false },
                            onOpenDraft = { onOpenDraft(DraftRequest(draftId = it)) },
                            accounts = accounts,
                            opening = searchOpenings,
                        )
                    }
                    return
                }
                val thread = openThread
                if (thread != null && messageId == null) {
                    BackHandler { openThread = null }
                    saved.SaveableStateProvider("thread-${thread.first}") {
                        ConversationScreen(
                            threadId = thread.first,
                            title = thread.second,
                            originFolderId = thread.third,
                            onBack = { openThread = null },
                            onOpenMessage = { openFrom(it, OpenedFrom.THREAD) },
                            onReply = onReply,
                            onComposeTo = onComposeTo,
                            onShownMessages = {
                                threadOrder = it
                                threadOrderOf = thread.first
                            },
                            closing = { openThread == null || openMessage == null },
                        )
                    }
                    return
                }
                if (messageId != null) {
                    BackHandler { openMessage = null }
                    Box(Modifier.mailShortcuts(onCompose, { openMessageAt(1) }, { openMessageAt(-1) })) { detail() }
                    return
                }
            } else {
                // Side by side, Back closes the message first, then search or the conversation.
                BackHandler(enabled = messageId != null) { openMessage = null }
                BackHandler(enabled = messageId == null && (showSearch || openThread != null)) {
                    showSearch = false
                    openThread = null
                }
            }
            val drawerState = rememberDrawerState(DrawerValue.Closed)
            val outbox =
                hiltViewModel<OutboxViewModel, OutboxViewModel.Factory>(
                    key = "outbox-$accountId",
                    creationCallback = { factory -> factory.create(accountId) },
                )
            val outboxEntries by outbox.entries.collectAsStateWithLifecycle()
            // "Sending N messages…" while a sender uploads this account's mail (#1314), from state, so it comes back
            // after a rotation or a return to the mailbox, and goes as soon as the attempt ends.
            val outboxSending by outbox.sendingNow.collectAsStateWithLifecycle()
            val sendingNow =
                sendingCount(outboxEntries, outboxSending, nowSeconds(ticking = outboxSending))
            // Counted again whenever the drawer opens, so the Outbox entry is current.
            LaunchedEffect(drawerState.isOpen) { outbox.refresh() }
            val scope = rememberCoroutineScope()
            BackHandler(enabled = drawerState.isOpen) { scope.launch { drawerState.close() } }
            val permanentDrawer = layout == MailLayout.THREE_PANES
            val closeDrawer: () -> Unit = { if (!permanentDrawer) scope.launch { drawerState.close() } }
            val drawer: @Composable () -> Unit = {
                FolderDrawer(
                    folders = state.folders,
                    selectedFolderId = selected.id,
                    onSelect = { id ->
                        viewModel.select(id)
                        openMessage = null
                        openThread = null
                        closeDrawer()
                    },
                    onOpenSettings = {
                        closeDrawer()
                        showSettings = true
                    },
                    onOpenLocalDrafts = {
                        closeDrawer()
                        showDrafts = true
                    },
                    outboxCount = outboxEntries.size,
                    accounts = accounts,
                    currentAccountId = accountId,
                    onSwitchAccount = { id ->
                        closeDrawer()
                        if (id == accountId) {
                            // The current account, tapped in All inboxes: open its inbox (#373 review).
                            viewModel.openInbox()
                            openMessage = null
                            openThread = null
                        } else {
                            // A close for the open conversation: its Undo goes to the list (#805 review).
                            openMessage = null
                            openThread = null
                            onSwitchAccount(id)
                        }
                    },
                    unifiedUnread = state.unifiedUnread,
                    onOpenOutbox = {
                        closeDrawer()
                        showOutbox = true
                    },
                    onManageFolders =
                        if (state.canManageFolders) {
                            {
                                closeDrawer()
                                showManageFolders = true
                            }
                        } else {
                            null
                        },
                    permanent = permanentDrawer,
                )
            }
            val list: @Composable () -> Unit = {
                val thread = openThread
                val openMessageIds = rememberMarkedMessages(layout, shownId, messageId)
                when {
                    layout != MailLayout.ONE_PANE && showSearch ->
                        saved.SaveableStateProvider(SEARCH_KEY) {
                            SearchScreen(
                                accountId = accountId,
                                folderId = selected.id,
                                onOpenMessage = { openFrom(it, OpenedFrom.SEARCH) },
                                onBack = { showSearch = false },
                                onOpenDraft = { onOpenDraft(DraftRequest(draftId = it)) },
                                accounts = accounts,
                                opening = searchOpenings,
                                openMessageIds = openMessageIds,
                            )
                        }
                    layout != MailLayout.ONE_PANE && thread != null ->
                        saved.SaveableStateProvider("thread-${thread.first}") {
                            ConversationScreen(
                                threadId = thread.first,
                                title = thread.second,
                                originFolderId = thread.third,
                                onBack = { openThread = null },
                                onOpenMessage = { openFrom(it, OpenedFrom.THREAD) },
                                onReply = onReply,
                                onComposeTo = onComposeTo,
                                onShownMessages = {
                                    threadOrder = it
                                    threadOrderOf = thread.first
                                },
                                closing = { openThread == null || openMessage == null },
                                openMessageIds = openMessageIds,
                            )
                        }
                    else ->
                        saved.SaveableStateProvider("folder-${selected.id}") {
                            // Accounts whose sign-in expired (#663): this one, or in All inboxes every one.
                            val needing =
                                accounts.filter {
                                    it.needsSignIn && (selected.id == UNIFIED_FOLDER_ID || it.id == accountId)
                                }
                            MessageListScreen(
                                accountId = accountId,
                                banner =
                                    if (needing.isEmpty() && sendingNow == 0) {
                                        null
                                    } else {
                                        {
                                            Column {
                                                if (sendingNow > 0) SendingStrip(sendingNow) { showOutbox = true }
                                                // Keyed by account (#895 review).
                                                SignInAgainBanners(needing, onSignedIn = onAccountsChanged)
                                            }
                                        }
                                    },
                                onSignInExpired = onAccountsChanged,
                                accountLabels = accountLabels,
                                openMessageIds = openMessageIds,
                                folderId = selected.id,
                                title =
                                    if (selected.id == UNIFIED_FOLDER_ID) {
                                        stringResource(R.string.all_inboxes)
                                    } else {
                                        folderName(selected)
                                    },
                                // A draft opens for editing, not reading (#1043).
                                onOpenMessage = { openFrom(it, OpenedFrom.LIST) },
                                onOpenFolders =
                                    if (permanentDrawer) {
                                        null
                                    } else {
                                        (
                                            {
                                                scope.launch { drawerState.open() }
                                            }
                                        )
                                    },
                                folders = state.folders,
                                onOpenSearch = {
                                    searchOpenings++
                                    showSearch = true
                                },
                                onOpenThread = { id, title ->
                                    openThread = Triple(id, title, selected.id.takeIf { it != UNIFIED_FOLDER_ID })
                                },
                                onCompose = onCompose,
                                composeFabModifier = composeFabModifier,
                                notice = notice,
                                onNoticeShown = onNoticeShown,
                                onShownMessages = { listOrder = it },
                            )
                        }
                }
            }
            val panes: @Composable () -> Unit = { MailPanes(layout, list, detail) }
            Box(Modifier.fillMaxSize().mailShortcuts(onCompose, { openMessageAt(1) }, { openMessageAt(-1) })) {
                if (permanentDrawer) {
                    PermanentNavigationDrawer(drawerContent = drawer) { panes() }
                } else {
                    ModalFolderDrawer(drawerState = drawerState, drawerContent = drawer) { panes() }
                }
            }
        }
        state.isLoading ->
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
        loadError != null -> Message(stringResource(errorText(loadError)), onRetry = viewModel::retry)
        else -> Message(stringResource(R.string.folders_none), onRetry = viewModel::retry)
    }
}

@Composable
private fun Message(
    text: String,
    onRetry: () -> Unit,
) {
    Box(Modifier.fillMaxSize().padding(24.dp), contentAlignment = Alignment.Center) {
        Column(horizontalAlignment = Alignment.CenterHorizontally) {
            Text(text)
            TextButton(onClick = onRetry) { Text(stringResource(R.string.message_list_retry)) }
        }
    }
}

/** What an open request from outside does next (#926, #934 review). */
internal sealed interface OpenStep {
    /** Select this folder first; the message opens once it is shown. */
    data class SelectFolder(
        val folderId: Long,
    ) : OpenStep

    /** Open the requested message here. */
    data object Open : OpenStep

    /** Nothing more to do: the message is already open, or the request was for the inbox only. */
    data object Done : OpenStep
}

/**
 * The next step for open request [requested] (a message, or 0 for the inbox), with [routed] true once its folder
 * was chosen, in [selected] among [folders] with [openMessage] open.
 */
internal fun openRequestStep(
    requested: Long,
    routed: Boolean,
    selected: FolderSummary,
    folders: List<FolderSummary>,
    openMessage: Long?,
): OpenStep {
    // A real folder is only selected once the folder list holds it, so [folders] is loaded here (#934 review).
    if (!routed) openRequestFolder(selected, folders)?.let { return OpenStep.SelectFolder(it) }
    return if (requested <= 0 || openMessage == requested) OpenStep.Done else OpenStep.Open
}

/**
 * The folder an open request from outside (a notification, the widget) selects first, or null to stay (#926):
 * those only show inbox mail, so the account's inbox, unless the inbox or All inboxes is already shown.
 */
internal fun openRequestFolder(
    selected: FolderSummary,
    folders: List<FolderSummary>,
): Long? {
    if (selected.id == UNIFIED_FOLDER_ID || selected.role == FolderRole.INBOX) return null
    return folders.firstOrNull { it.role == FolderRole.INBOX }?.id
}

/**
 * The messages the list marks as open beside it (#1450): the one the reader shows ([shownId], the copy once it
 * followed a move, #1025) and the one asked for ([messageId]). Both, as the list may still hold either row after a
 * move (#1450 self-review); they're the same message. None in one pane, where the list isn't shown with it.
 */
internal fun markedMessages(
    layout: MailLayout,
    shownId: Long?,
    messageId: Long?,
): Set<Long> = if (layout == MailLayout.ONE_PANE) emptySet() else setOfNotNull(shownId, messageId)

/**
 * [markedMessages], the same set until one of its inputs changes (#1768 review): a new one on every recomposition
 * of the mailbox would make every row of the list redraw with it.
 */
@Composable
internal fun rememberMarkedMessages(
    layout: MailLayout,
    shownId: Long?,
    messageId: Long?,
): Set<Long> = remember(layout, shownId, messageId) { markedMessages(layout, shownId, messageId) }

/** The key of the search results' saved state; there is one search at a time (#1312). */
private const val SEARCH_KEY = "search"

/** A list of message ids, saved as a [LongArray] (#1317). */
private val idListSaver: Saver<List<Long>, LongArray> = Saver(save = { it.toLongArray() }, restore = { it.toList() })
