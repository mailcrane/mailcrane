package app.mailcrane.ui.message

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.content.res.Resources
import android.net.Uri
import android.os.Build
import android.text.format.Formatter
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.DrawableRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.PlainTooltip
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TooltipAnchorPosition
import androidx.compose.material3.TooltipBox
import androidx.compose.material3.TooltipDefaults
import androidx.compose.material3.rememberTooltipState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isCtrlPressed
import androidx.compose.ui.input.key.isMetaPressed
import androidx.compose.ui.input.key.isShiftPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.layout.IntrinsicMeasurable
import androidx.compose.ui.layout.IntrinsicMeasureScope
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.Measurable
import androidx.compose.ui.layout.MeasurePolicy
import androidx.compose.ui.layout.MeasureResult
import androidx.compose.ui.layout.MeasureScope
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.onLongClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.isUnspecified
import androidx.compose.ui.unit.sp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import app.mailcrane.R
import app.mailcrane.core.AttachmentInfo
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.InlinePart
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.ReplyKind
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.TrackerInfo
import app.mailcrane.core.sanitizeFilename
import app.mailcrane.settings.MarkReadMode
import app.mailcrane.ui.components.CollectPending
import app.mailcrane.ui.components.ColourFlagSheet
import app.mailcrane.ui.components.MailcraneTopBar
import app.mailcrane.ui.compose.ComposePrefill
import app.mailcrane.ui.compose.ReplyRequest
import app.mailcrane.ui.folders.folderName
import app.mailcrane.ui.folders.takesMoves
import app.mailcrane.ui.messagelist.errorText
import app.mailcrane.ui.theme.LocalDarkMessageBodies
import app.mailcrane.ui.theme.LocalDarkTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import java.io.File
import java.text.BreakIterator
import java.time.DateTimeException
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.util.Locale

/** Message [messageId], opened from the list. */
@Composable
fun MessageScreen(
    messageId: Long,
    onBack: () -> Unit,
    folders: List<FolderSummary> = emptyList(),
    /** The account it belongs to: the list of that account shows its Undo after Archive or Delete (#1008). */
    accountId: Long,
    /**
     * The message was archived, deleted or moved (M4-15); the caller shows what comes next. Its id is the one
     * acted on: the copy, after following a move (#1025).
     */
    onLeft: (Long) -> Unit = { onBack() },
    /** The id of the message shown, as it changes: the copy once a move is followed (#1025). */
    onShownId: (Long) -> Unit = {},
    /** Opens folder [Long], where the message was found to have moved (#979). */
    onOpenFolder: (Long) -> Unit = {},
    onReply: (ReplyRequest) -> Unit = {},
    onComposeTo: (ComposePrefill) -> Unit = {},
    /** The account's address, named in the unsubscribe confirm (#1057). */
    accountLabel: String? = null,
    onCreateRule: ((String) -> Unit)? = null,
    viewModel: MessageViewModel =
        hiltViewModel<MessageViewModel, MessageViewModel.Factory>(
            key = "message-$messageId",
            creationCallback = { factory -> factory.create(messageId) },
        ),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val context = LocalContext.current
    val snackbar = remember { SnackbarHostState() }
    val resources = LocalResources.current
    // An unsubscribe email the dialog can send straight away (#1057): only from an account this mailbox knows the
    // message is in; otherwise the dialog's Unsubscribe opens compose as before, where the From can be chosen (in
    // All inboxes it may be another account's message, #1089 self-review).
    val unsubscriber: UnsubscribeSendViewModel = hiltViewModel()
    val unsubscribeSending by unsubscriber.sending.collectAsStateWithLifecycle()
    val unsubscribeSent by unsubscriber.sent.collectAsStateWithLifecycle()
    val composeTo by rememberUpdatedState(onComposeTo)
    val open = state as? MessageState.Ready
    // Sent (to the outbox or out): its action isn't offered again, even after a refresh (#1089 review).
    LaunchedEffect(open?.message?.id, unsubscribeSent) {
        open?.message?.id?.let { if (it in unsubscribeSent) viewModel.emailUnsubscribeSent() }
    }
    val mailto = open?.unsubscribe?.mailto
    val body = mailto?.body.orEmpty()
    val unsubscribeEmail =
        if (mailto != null &&
            accountLabel != null &&
            body.length <= MAX_DIRECT_BODY &&
            folders.any { it.id == open.message.folderId }
        ) {
            // A blank subject is sent and shown as "unsubscribe" (#1089 review).
            val subject = mailto.subject?.takeIf { it.isNotBlank() } ?: "unsubscribe"
            val prefill = ComposePrefill(mailto.address, subject, body)
            UnsubscribeEmail(
                from = accountLabel,
                subject = prefill.subject,
                body = body,
                onSend = { unsubscriber.send(open.message.id, accountId, prefill) },
                onEdit = { composeTo(prefill) },
            )
        } else {
            null
        }

    // A Delete that would be for good, waiting for the user's yes (#1068): the view model's, per message.
    val confirmForGood by viewModel.confirmForGood.collectAsStateWithLifecycle()
    confirmForGood?.let { asked ->
        DeleteThisForGoodDialog(
            onConfirm = { viewModel.deleteForGood(asked, accountId) },
            onDismiss = viewModel::cancelDeleteForGood,
        )
    }
    val back by rememberUpdatedState(onBack)
    val left by rememberUpdatedState(onLeft)
    val shown by rememberUpdatedState(onShownId)
    LaunchedEffect(viewModel) { viewModel.shownId.collect { shown(it) } }
    // Shown again with a kept view model: read the message again, so its read state is current (#372 QA).
    // Leaving drops a link tap still waiting for the settings (#696 review); leaving for good, not for a rotation,
    // also drops a link or navigation not acted on yet (#1149).
    val activity = LocalActivity.current
    DisposableEffect(viewModel) {
        viewModel.onShown()
        onDispose { viewModel.onHidden(leftForGood = activity?.isChangingConfigurations != true) }
    }
    // "Mark as read: After 2 seconds" (M4-15): counts only while the message is on screen and the app is
    // in front, so leaving sooner keeps it unread.
    val markReadMode by viewModel.markReadMode.collectAsStateWithLifecycle()
    val shownId = (state as? MessageState.Ready)?.message?.id
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(shownId, markReadMode) {
        if (shownId != null && markReadMode == MarkReadMode.AFTER_DELAY) {
            lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) { viewModel.markReadAfterDelay() }
        }
    }
    // Held until acted on (#1149): a notice cut short by a rotation shows again on the next screen, while what
    // navigates or opens another app happens exactly once.
    CollectPending(viewModel.effects, once = { it.onlyOnce }) { effect ->
        when (effect) {
            MessageEffect.Close -> back()
            is MessageEffect.Left -> left(effect.messageId)
            is MessageEffect.ActionRefused ->
                snackbar.showSnackbar(
                    resources.getString(
                        when (effect.reason) {
                            ActionRefusal.NO_ARCHIVE_FOLDER -> R.string.action_no_archive_folder
                            ActionRefusal.ALREADY_ARCHIVED -> R.string.conversation_already_archived
                            ActionRefusal.CANNOT_SNOOZE -> R.string.snooze_no_message_id
                            ActionRefusal.WAKING -> R.string.snooze_waking_try_again
                            ActionRefusal.LEAVING_WHILE_WAKING -> R.string.action_waking
                            ActionRefusal.FAILED -> R.string.action_not_applied
                        },
                    ),
                )
            is MessageEffect.ComposeUnsubscribe -> onComposeTo(effect.prefill)
            is MessageEffect.OpenLink -> openLink(context, Uri.parse(effect.url))
            is MessageEffect.OpenUnsubscribePage -> openLink(context, Uri.parse(effect.url))
            is MessageEffect.Unsubscribed ->
                snackbar.showSnackbar(
                    resources.getString(
                        if (effect.success) R.string.unsubscribe_done else R.string.unsubscribe_failed,
                    ),
                )
        }
    }
    // Attachments (M2-04): open in another app (asking first for risky types) or save a copy.
    val scope = rememberCoroutineScope()
    var confirmOpen by remember { mutableStateOf<Pair<AttachmentInfo, File>?>(null) }
    var saving by remember { mutableStateOf<AttachmentInfo?>(null) }
    val openSaved: (File, String) -> Unit = { file, mimeType ->
        if (!openAttachment(context, file, mimeType)) {
            scope.launch { snackbar.showSnackbar(resources.getString(R.string.attachment_cant_open)) }
        }
    }
    // The file is written first and the check runs on its own name: the core's safe_filename can
    // turn a harmless-looking `update.apk.` into `update.apk`, and that's what the other app sees (#1258).
    val openChecked: (AttachmentInfo) -> Unit = { a ->
        scope.launch {
            val file = viewModel.attachmentFile(a.partId, attachmentCacheDir(context))
            when {
                file == null -> snackbar.showSnackbar(resources.getString(R.string.attachment_cant_open))
                asksBeforeOpening(a.name, file.name, a.mimeType) -> confirmOpen = a to file
                else -> openSaved(file, a.mimeType)
            }
        }
    }
    val createDocument =
        rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { uri ->
            val a = saving
            saving = null
            if (uri != null && a != null) {
                scope.launch {
                    val file = viewModel.attachmentFile(a.partId, attachmentCacheDir(context))
                    val ok = file != null && copyToDocument(context, file, uri)
                    snackbar.showSnackbar(
                        resources.getString(if (ok) R.string.attachment_saved else R.string.attachment_cant_save),
                    )
                }
            }
        }
    confirmOpen?.let { (a, file) ->
        // Not opened: the copy written for the check goes.
        val cancel = {
            confirmOpen = null
            scope.launch(Dispatchers.IO) { file.delete() }
            Unit
        }
        AlertDialog(
            onDismissRequest = cancel,
            title = { Text(stringResource(R.string.attachment_risky_title)) },
            // The saved name, which is what the other app sees, not the sender's disguise (#1258).
            text = { Text(stringResource(R.string.attachment_risky_text, file.name)) },
            confirmButton = {
                TextButton(onClick = {
                    confirmOpen = null
                    openSaved(file, a.mimeType)
                }) { Text(stringResource(R.string.attachment_open_anyway)) }
            },
            dismissButton = {
                TextButton(onClick = cancel) { Text(stringResource(R.string.unsubscribe_cancel)) }
            },
        )
    }
    val linkPreview by viewModel.linkPreview.collectAsStateWithLifecycle()
    linkPreview?.let { preview ->
        LinkPreviewDialog(
            preview = preview,
            onOpen = viewModel::openPreviewedLink,
            onDismiss = viewModel::dismissLinkPreview,
        )
    }
    var snoozing by rememberSaveable { mutableStateOf(false) }
    var colouring by rememberSaveable { mutableStateOf(false) }
    val ready = state as? MessageState.Ready
    // The message went (or reloads): the sheet doesn't come back by itself.
    LaunchedEffect(ready == null) { if (ready == null) colouring = false }
    if (colouring && ready != null) {
        ColourFlagSheet(
            on = ready.message.colourFlags.toSet(),
            onToggle = viewModel::setColourFlag,
            onDismiss = { colouring = false },
        )
    }
    val askNotifications = rememberNotificationPermissionRequest()
    if (snoozing) {
        SnoozeSheet(
            onPick = {
                snoozing = false
                askNotifications()
                viewModel.snooze(it)
            },
            onDismiss = { snoozing = false },
        )
    }
    MessageContent(
        state = state,
        onBack = onBack,
        onUnsnooze = viewModel::unsnooze,
        onOpenAttachment = openChecked,
        onSaveAttachment = { a ->
            saving = a
            createDocument.launch(sanitizeFilename(a.name.ifBlank { "attachment" }))
        },
        snackbar = snackbar,
        folders = folders,
        onOpenFolder = onOpenFolder,
        onReply = { kind ->
            val ready = state as? MessageState.Ready ?: return@MessageContent
            onReply(ReplyRequest(ready.message.id, kind, quoteHeader(resources, ready.message, kind)))
        },
        actions =
            MessageActions(
                onArchive = { viewModel.archive(accountId) },
                onDelete = { viewModel.delete(accountId) },
                onMarkUnread = viewModel::markUnread,
                onMarkRead =
                    (state as? MessageState.Ready)?.takeIf { !it.message.isSeen }?.let { viewModel::markReadByHand },
                onToggleFlag = viewModel::toggleFlag,
                onMove = viewModel::moveTo,
                onSnooze = { snoozing = true },
                onColourFlags = { colouring = true },
                onCreateRule =
                    onCreateRule?.let { create ->
                        {
                            (state as? MessageState.Ready)
                                ?.message
                                ?.from
                                ?.email
                                ?.let(create)
                        }
                    },
            ),
        onUnsubscribe = viewModel::unsubscribe,
        unsubscribeEmail = unsubscribeEmail,
        unsubscribeSending = open?.message?.id in unsubscribeSending,
        onRetry = viewModel::load,
        onLoadRemoteImages = viewModel::loadRemoteImages,
        inlinePart = viewModel::inlinePart,
        onOpenLink = { viewModel.onLinkTapped(it.toString()) },
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun MessageContent(
    state: MessageState,
    onBack: () -> Unit,
    onRetry: () -> Unit,
    onLoadRemoteImages: () -> Unit,
    inlinePart: (String) -> InlinePart?,
    onOpenLink: (Uri) -> Unit,
    snackbar: SnackbarHostState = remember { SnackbarHostState() },
    folders: List<FolderSummary> = emptyList(),
    actions: MessageActions = MessageActions(),
    onReply: (ReplyKind) -> Unit = {},
    onUnsubscribe: () -> Unit = {},
    unsubscribeEmail: UnsubscribeEmail? = null,
    unsubscribeSending: Boolean = false,
    onUnsnooze: () -> Unit = {},
    onOpenAttachment: (AttachmentInfo) -> Unit = {},
    onSaveAttachment: (AttachmentInfo) -> Unit = {},
    /** Opens the folder the message was found to have moved to (#979). */
    onOpenFolder: (Long) -> Unit = {},
) {
    Scaffold(
        modifier =
            Modifier.messageShortcuts(
                enabled = state is MessageState.Ready,
                actions = actions,
                onReply = onReply,
            ),
        snackbarHost = { SnackbarHost(snackbar) },
        bottomBar = { if (state is MessageState.Ready) ReplyBar(onReply) },
        topBar = {
            MailcraneTopBar(
                title = {},
                actions = {
                    if (state is MessageState.Ready) {
                        MessageToolbarActions(
                            flagged = state.message.isFlagged,
                            moveTargets = folders.filter { it.id != state.message.folderId && it.takesMoves },
                            actions = actions,
                            // Coming back from snooze: it can be snoozed again once it lands (#431); if this
                            // is the copy the wake moves, it can be moved, archived or deleted then too (#504).
                            waking = state.snooze?.waking == true,
                            locked = state.snooze?.copyLocked == true,
                        )
                    }
                },
                navigationIcon = {
                    IconButton(onClick = onBack) {
                        Icon(
                            painter = painterResource(R.drawable.ic_mc_back),
                            contentDescription = stringResource(R.string.message_back),
                        )
                    }
                },
            )
        },
    ) { padding ->
        Box(Modifier.fillMaxSize().padding(padding)) {
            when (state) {
                MessageState.Loading ->
                    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
                is MessageState.Failed ->
                    Box(Modifier.fillMaxSize().padding(24.dp), contentAlignment = Alignment.Center) {
                        Column(horizontalAlignment = Alignment.CenterHorizontally) {
                            val movedTo = state.movedTo?.let { id -> folders.find { it.id == id } }
                            if (movedTo != null) {
                                val name = folderName(movedTo)
                                val text =
                                    when (state.kind) {
                                        SyncErrorKind.MESSAGE_IN_TRASH -> R.string.message_in_trash
                                        SyncErrorKind.MESSAGE_IN_SPAM -> R.string.message_in_spam
                                        else -> R.string.message_moved_to
                                    }
                                Text(stringResource(text, name))
                                // Opens that folder's list, never the message there (#979, #980).
                                TextButton(onClick = { onOpenFolder(movedTo.id) }) {
                                    Text(stringResource(R.string.message_go_to_folder, name))
                                }
                            } else {
                                Text(stringResource(errorText(state.kind)))
                            }
                            // Moved or deleted (#748): Back first; Retry stays, as a server hiccup can look the
                            // same (#962 review).
                            if (state.kind in GONE_KINDS) {
                                TextButton(onClick = onBack) { Text(stringResource(R.string.message_gone_back)) }
                            }
                            TextButton(onClick = onRetry) { Text(stringResource(R.string.message_list_retry)) }
                        }
                    }
                is MessageState.Ready ->
                    Message(
                        state,
                        onLoadRemoteImages,
                        inlinePart,
                        onOpenLink,
                        onUnsubscribe,
                        unsubscribeEmail,
                        unsubscribeSending,
                        onUnsnooze,
                        onOpenAttachment,
                        onSaveAttachment,
                    )
            }
        }
    }
}

@Composable
private fun Message(
    state: MessageState.Ready,
    onLoadRemoteImages: () -> Unit,
    inlinePart: (String) -> InlinePart?,
    onOpenLink: (Uri) -> Unit,
    onUnsubscribe: () -> Unit,
    unsubscribeEmail: UnsubscribeEmail?,
    unsubscribeSending: Boolean,
    onUnsnooze: () -> Unit,
    onOpenAttachment: (AttachmentInfo) -> Unit = {},
    onSaveAttachment: (AttachmentInfo) -> Unit = {},
) {
    val message = state.message
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
        Headers(message)
        DisplayNameBanner(message.senderCheck?.displayNameWarning)
        state.unsubscribe?.let {
            UnsubscribeAction(it, state.unsubscribing, onUnsubscribe, unsubscribeEmail, unsubscribeSending)
        }
        state.snooze?.let { SnoozedBanner(it, onUnsnooze) }
        val trackers = (message.body as? MessageBody.Html)?.trackers.orEmpty()
        if (trackers.isNotEmpty()) TrackersIndicator(trackers)
        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
        if (state.showRemoteBanner) RemoteImagesBanner(onLoadRemoteImages)
        when (val body = message.body) {
            is MessageBody.Plain -> PlainBody(body.text, onOpenLink)
            is MessageBody.Html -> {
                val dark = LocalDarkTheme.current
                val darken = dark && LocalDarkMessageBodies.current && darkeningSupported
                val webView = @Composable { m: Modifier ->
                    SafeWebView(
                        html = body.html,
                        allowRemote = state.remoteAllowed,
                        inlinePart = inlinePart,
                        onOpenLink = onOpenLink,
                        modifier = m.fillMaxWidth().testTag("message-html"),
                        darken = darken,
                    )
                }
                if (dark && !darken) {
                    // Most HTML mail assumes a white page: show it on a light "paper" card in dark mode.
                    Surface(
                        shape = RoundedCornerShape(12.dp),
                        color = androidx.compose.ui.graphics.Color.White,
                        modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp),
                    ) { webView(Modifier.padding(4.dp)) }
                } else {
                    webView(Modifier)
                }
            }
            // The view model downloads the body before showing the message.
            MessageBody.NotDownloaded -> {}
        }
        if (message.attachments.isNotEmpty()) Attachments(message.attachments, onOpenAttachment, onSaveAttachment)
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Headers(message: MessageDetail) {
    val locale = LocalConfiguration.current.locales[0]
    val date = remember(message.date, locale) { formatFullDate(message.date, ZoneId.systemDefault(), locale) }
    Column(
        modifier = Modifier.padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        SelectionContainer {
            Text(
                text = message.subject.ifBlank { stringResource(R.string.message_no_subject) },
                style = MaterialTheme.typography.headlineSmall,
                modifier = Modifier.semantics { heading() },
            )
        }
        val sender =
            label(message.from).ifBlank { stringResource(R.string.message_unknown_sender) }
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            itemVerticalAlignment = Alignment.CenterVertically,
        ) {
            HeaderLine(stringResource(R.string.message_header_from), sender)
            SenderAuthChip(message.senderCheck)
        }
        if (message.to.isNotEmpty()) {
            HeaderLine(stringResource(R.string.message_header_to), message.to.joinToString(", ") { label(it) })
        }
        if (message.cc.isNotEmpty()) {
            HeaderLine(stringResource(R.string.message_header_cc), message.cc.joinToString(", ") { label(it) })
        }
        if (date.isNotEmpty()) {
            Text(
                text = date,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/** "N trackers blocked" under the header; tapping lists them (M5-01). */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun TrackersIndicator(trackers: List<TrackerInfo>) {
    var open by rememberSaveable { mutableStateOf(false) }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        modifier =
            Modifier
                .fillMaxWidth()
                .clickable { open = true }
                .padding(horizontal = 16.dp, vertical = 8.dp)
                .testTag("trackers-indicator"),
    ) {
        Icon(
            painter = painterResource(R.drawable.ic_mc_shield),
            contentDescription = null,
            tint = MaterialTheme.colorScheme.primary,
            modifier = Modifier.size(18.dp),
        )
        Text(
            text = pluralStringResource(R.plurals.message_trackers_blocked, trackers.size, trackers.size),
            style = MaterialTheme.typography.labelLarge,
            color = MaterialTheme.colorScheme.primary,
        )
    }
    if (open) {
        ModalBottomSheet(onDismissRequest = { open = false }) {
            TrackersSheet(trackers)
        }
    }
}

@Composable
internal fun TrackersSheet(trackers: List<TrackerInfo>) {
    Column(Modifier.navigationBarsPadding().padding(bottom = 16.dp).testTag("trackers-sheet")) {
        Text(
            text = stringResource(R.string.message_trackers_title),
            style = MaterialTheme.typography.titleLarge,
            modifier = Modifier.padding(horizontal = 24.dp).semantics { heading() },
        )
        Text(
            text = stringResource(R.string.message_trackers_explain),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(horizontal = 24.dp, vertical = 12.dp),
        )
        trackers.forEach { tracker ->
            ListItem(
                headlineContent = {
                    Text(tracker.service ?: stringResource(R.string.message_trackers_unknown_service))
                },
                supportingContent = {
                    Text(tracker.domain.ifEmpty { stringResource(R.string.message_trackers_no_domain) })
                },
                leadingContent = {
                    Icon(painter = painterResource(R.drawable.ic_mc_shield), contentDescription = null)
                },
            )
        }
    }
}

@Composable
private fun HeaderLine(
    name: String,
    value: String,
) {
    SelectionContainer {
        Text(
            text =
                buildAnnotatedString {
                    pushStyle(SpanStyle(color = MaterialTheme.colorScheme.onSurfaceVariant))
                    append(name)
                    pop()
                    append(" ")
                    append(value)
                },
            style = MaterialTheme.typography.bodyMedium,
        )
    }
}

@Composable
internal fun RemoteImagesBanner(onLoadRemoteImages: () -> Unit) {
    Surface(
        color = MaterialTheme.colorScheme.secondaryContainer,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
        shape = MaterialTheme.shapes.medium,
    ) {
        Layout(
            content = {
                Text(
                    text = stringResource(R.string.message_remote_hidden),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSecondaryContainer,
                )
                TextButton(onClick = onLoadRemoteImages) { Text(stringResource(R.string.message_remote_load)) }
            },
            modifier = Modifier.fillMaxWidth().padding(start = 16.dp, end = 8.dp, top = 4.dp, bottom = 4.dp),
            measurePolicy = BannerMeasurePolicy,
        )
    }
}

/** [bannerLayout] for the label and the button, with intrinsics that follow its same two paths (#1301). */
private object BannerMeasurePolicy : MeasurePolicy {
    private val wrappedLabelTop = 8.dp

    override fun MeasureScope.measure(
        measurables: List<Measurable>,
        constraints: Constraints,
    ): MeasureResult = bannerLayout(measurables[0], measurables[1], constraints, wrappedLabelTop.roundToPx())

    // One line: the label and the button side by side at their natural widths.
    override fun IntrinsicMeasureScope.maxIntrinsicWidth(
        measurables: List<IntrinsicMeasurable>,
        height: Int,
    ): Int = measurables[0].maxIntrinsicWidth(height) + measurables[1].maxIntrinsicWidth(height)

    // Wrapped: the label wraps to its longest word, the button is never narrowed.
    override fun IntrinsicMeasureScope.minIntrinsicWidth(
        measurables: List<IntrinsicMeasurable>,
        height: Int,
    ): Int = maxOf(measurables[0].minIntrinsicWidth(height), measurables[1].maxIntrinsicWidth(height))

    override fun IntrinsicMeasureScope.minIntrinsicHeight(
        measurables: List<IntrinsicMeasurable>,
        width: Int,
    ): Int =
        bannerIntrinsicHeight(measurables[0], measurables[1], width, wrappedLabelTop.roundToPx()) { child, w ->
            child.minIntrinsicHeight(w)
        }

    override fun IntrinsicMeasureScope.maxIntrinsicHeight(
        measurables: List<IntrinsicMeasurable>,
        width: Int,
    ): Int =
        bannerIntrinsicHeight(measurables[0], measurables[1], width, wrappedLabelTop.roundToPx()) { child, w ->
            child.maxIntrinsicHeight(w)
        }
}

/**
 * The banner's height at [width] on the path [bannerLayout] would take there: one line when [width] is
 * unbounded or the one-line width fits, otherwise the label over the button. [height] is the children's min or
 * max intrinsic height, matching the query.
 */
private fun bannerIntrinsicHeight(
    label: IntrinsicMeasurable,
    button: IntrinsicMeasurable,
    width: Int,
    wrappedLabelTop: Int,
    height: (IntrinsicMeasurable, Int) -> Int,
): Int {
    // As in bannerLayout, where the button is measured within the width, so it's never wider than that.
    val buttonWidth = button.maxIntrinsicWidth(Constraints.Infinity).coerceAtMost(width)
    val oneLineWidth = label.maxIntrinsicWidth(Constraints.Infinity) + buttonWidth
    return if (width == Constraints.Infinity || oneLineWidth <= width) {
        val labelWidth = if (width == Constraints.Infinity) width else width - buttonWidth
        maxOf(height(label, labelWidth), height(button, width))
    } else {
        wrappedLabelTop + height(label, width) + height(button, width)
    }
}

/**
 * The remote-images banner's label and action (#1278): on one line, the label at the start and the button at
 * the end, when both fit at their natural widths; otherwise the label takes the whole width and the button sits
 * under it at the end, as in a Material banner. A `FlowRow` put the wrapped button at the start, where the
 * button's own content padding indented its text past the label. Neither is squeezed into a narrow column at
 * large text (#995): the label is only narrowed on the one-line path, where its whole text fits.
 *
 * On the wrapped path the label starts [wrappedLabelTop] down, so it doesn't sit against the banner's top edge;
 * the button follows right under it, since its own 48 dp touch height already leaves space above its text.
 * With unbounded width (a horizontal scroll) the banner takes its one-line width, or the incoming minimum width
 * when that is wider, with the button at its end. Its intrinsics ([BannerMeasurePolicy]) follow the same two
 * paths: the max intrinsic width is the one-line width, the min intrinsic width the wrapped one (the label's
 * longest word or the whole button, whichever is wider), and the intrinsic heights are those of the path taken
 * at the given width.
 */
private fun MeasureScope.bannerLayout(
    label: Measurable,
    button: Measurable,
    constraints: Constraints,
    wrappedLabelTop: Int,
): MeasureResult {
    val loose = constraints.copy(minWidth = 0, minHeight = 0)
    val action = button.measure(loose)
    val oneLineWidth = label.maxIntrinsicWidth(Constraints.Infinity) + action.width
    val width = if (constraints.hasBoundedWidth) constraints.maxWidth else maxOf(oneLineWidth, constraints.minWidth)
    val oneLine = oneLineWidth <= width
    return if (oneLine) {
        val text = label.measure(loose.copy(maxWidth = width - action.width))
        val height = maxOf(text.height, action.height).coerceIn(constraints.minHeight, constraints.maxHeight)
        layout(width, height) {
            text.placeRelative(0, (height - text.height) / 2)
            action.placeRelative(width - action.width, (height - action.height) / 2)
        }
    } else {
        val text = label.measure(loose)
        val actionY = wrappedLabelTop + text.height
        val height = (actionY + action.height).coerceIn(constraints.minHeight, constraints.maxHeight)
        layout(width, height) {
            text.placeRelative(0, wrappedLabelTop)
            action.placeRelative(width - action.width, actionY)
        }
    }
}

@Composable
private fun PlainBody(
    text: String,
    onOpenLink: (Uri) -> Unit,
) {
    val linkColor = MaterialTheme.colorScheme.primary
    val annotated =
        remember(text, linkColor) {
            linkify(text, TextLinkStyles(SpanStyle(color = linkColor, textDecoration = TextDecoration.Underline))) {
                onOpenLink(Uri.parse(it))
            }
        }
    SelectionContainer {
        Text(
            text = annotated,
            style = MaterialTheme.typography.bodyLarge,
            modifier = Modifier.padding(16.dp).testTag("message-plain"),
        )
    }
}

@Composable
private fun Attachments(
    attachments: List<AttachmentInfo>,
    onOpen: (AttachmentInfo) -> Unit,
    onSave: (AttachmentInfo) -> Unit,
) {
    val context = LocalContext.current
    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(
            text = stringResource(R.string.message_attachments),
            style = MaterialTheme.typography.titleSmall,
            modifier = Modifier.semantics { heading() },
        )
        attachments.forEach { a ->
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth().clickable { onOpen(a) }.testTag("attachment"),
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_mc_attach),
                    contentDescription = null,
                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.size(20.dp),
                )
                Column(Modifier.padding(start = 12.dp).weight(1f)) {
                    Text(
                        text = a.name.ifBlank { stringResource(R.string.message_attachment_unnamed) },
                        style = MaterialTheme.typography.bodyMedium,
                    )
                    Text(
                        text = "${a.mimeType} · ${formatSize(context, a.size)}",
                        style = MaterialTheme.typography.bodySmall.copy(fontSize = 12.sp),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                TextButton(onClick = { onSave(a) }) { Text(stringResource(R.string.attachment_save)) }
            }
        }
    }
}

private fun label(a: MessageAddress): String =
    when {
        a.name.isNotBlank() && a.email.isNotBlank() -> "${a.name} <${a.email}>"
        else -> a.name.ifBlank { a.email }
    }

private fun formatSize(
    context: Context,
    size: ULong,
): String = Formatter.formatShortFileSize(context, size.coerceAtMost(Long.MAX_VALUE.toULong()).toLong())

/** Reply, Reply all and Forward, along the bottom of an open message. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun ReplyBar(onReply: (ReplyKind) -> Unit) {
    Surface(tonalElevation = 2.dp) {
        // A button that doesn't fit moves to a second line rather than being squeezed ("Forwa / rd", #995).
        FlowRow(
            Modifier.fillMaxWidth().navigationBarsPadding().padding(horizontal = 8.dp, vertical = 4.dp),
            horizontalArrangement = Arrangement.SpaceEvenly,
        ) {
            ReplyButton(R.drawable.ic_mc_reply, stringResource(R.string.message_reply)) { onReply(ReplyKind.REPLY) }
            ReplyButton(R.drawable.ic_mc_reply, stringResource(R.string.message_reply_all)) {
                onReply(ReplyKind.REPLY_ALL)
            }
            ReplyButton(R.drawable.ic_mc_forward, stringResource(R.string.message_forward)) {
                onReply(ReplyKind.FORWARD)
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ReplyButton(
    @DrawableRes icon: Int,
    text: String,
    onClick: () -> Unit,
) {
    // Set when even at its smallest the label is cut short (#1127): TalkBack and a long-press then give it whole.
    var cut by remember(text) { mutableStateOf(false) }
    val tooltip = rememberTooltipState()
    val scope = rememberCoroutineScope()
    // One left open when the label stops being cut (a rotation) goes with it (#1127 self-review).
    LaunchedEffect(cut) { if (!cut) tooltip.dismiss() }
    TooltipBox(
        positionProvider = TooltipDefaults.rememberTooltipPositionProvider(TooltipAnchorPosition.Above),
        tooltip = { PlainTooltip { Text(text) } },
        state = tooltip,
        enableUserInput = cut,
        // The tooltip's long-press would be a control of its own with no label around the button: cut, the two
        // are one button that reads the whole label, replies on a tap and shows the tooltip on a long-press.
        modifier =
            if (cut) {
                Modifier.clearAndSetSemantics {
                    contentDescription = text
                    role = Role.Button
                    onClick {
                        onClick()
                        true
                    }
                    onLongClick {
                        scope.launch { tooltip.show() }
                        true
                    }
                }
            } else {
                Modifier
            },
    ) {
        ReplyButtonContent(icon, text, onClick, onCut = { cut = it })
    }
}

@Composable
private fun ReplyButtonContent(
    @DrawableRes icon: Int,
    text: String,
    onClick: () -> Unit,
    onCut: (Boolean) -> Unit,
) {
    TextButton(onClick = onClick) {
        // The icon above the label when they don't fit side by side (a narrow screen at a large font size, or a
        // long translation): both stay, and the label is never squeezed mid-word (#1050).
        BoxWithConstraints {
            val measurer = rememberTextMeasurer()
            val style = LocalTextStyle.current
            val density = LocalDensity.current
            // Measured once per label, style and density (a font-scale change is a new density), not on every pass
            // (#1106 self-review and review).
            val measured = remember(text, style, measurer, density) { measurer.measure(text, style).size.width }
            val wide = with(density) { measured.toDp() }
            if (!stacksIcon(wide, maxWidth)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Icon(painterResource(icon), contentDescription = null, modifier = Modifier.size(REPLY_ICON))
                    Text(text, modifier = Modifier.padding(start = REPLY_GAP))
                }
            } else {
                // Wrapping between words at full size reads better than shrinking (#1127 self-review): only a piece
                // that can't wrap and doesn't fit on its own shrinks the label. Read here: maxWidth isn't reachable
                // inside Column.
                // The layout's locale, as Text breaks lines in it (#1155 review): the style's, else the screen's.
                val configuration = LocalConfiguration.current
                val locale =
                    style.localeList?.firstOrNull()?.let { Locale.forLanguageTag(it.toLanguageTag()) }
                        ?: configuration.locales[0]
                val segments = remember(text, locale) { lineSegments(text, locale) }
                val pieces = remember(segments) { segments.map { it.trim() }.filter { it.isNotEmpty() } }
                val widthPx = with(density) { maxWidth.roundToPx() }
                val size =
                    remember(pieces, style, measurer, density, widthPx) {
                        labelFontSize(style.fontSize, widthPx) { fontSize ->
                            pieces.maxOfOrNull { measurer.measure(it, style.copy(fontSize = fontSize)).size.width } ?: 0
                        }
                    }
                Column(Modifier.testTag(REPLY_STACKED), horizontalAlignment = Alignment.CenterHorizontally) {
                    Icon(painterResource(icon), contentDescription = null, modifier = Modifier.size(REPLY_ICON))
                    if (size != null) {
                        // Every piece fits at this size, so it wraps only where a line may break, never mid-word.
                        Text(text, textAlign = TextAlign.Center, fontSize = size)
                    } else {
                        val cutSize = cutFontSize(style.fontSize)
                        val lines =
                            remember(segments, style, measurer, density, widthPx) {
                                cutLabelLines(segments, widthPx) {
                                    measurer.measure(it, style.copy(fontSize = cutSize)).size.width
                                }
                            }
                        ShrunkLabel(text, lines, cutSize, onCut)
                    }
                }
            }
        }
    }
}

/** The localised line above the quoted text, or the forward intro line. */
internal fun quoteHeader(
    resources: Resources,
    message: MessageDetail,
    kind: ReplyKind,
): String =
    when (kind) {
        ReplyKind.FORWARD -> resources.getString(R.string.forward_header)
        else -> {
            val sender = message.from.name.ifBlank { message.from.email }
            val date = formatFullDate(message.date, ZoneId.systemDefault(), Locale.getDefault())
            if (date.isEmpty()) {
                resources.getString(R.string.reply_quote_header_no_date, sender)
            } else {
                resources.getString(R.string.reply_quote_header, date, sender)
            }
        }
    }

/** Darkening HTML mail needs Android 13's algorithmic darkening. */
private val darkeningSupported: Boolean get() = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU

/** Opens a tapped link in the browser or mail app; never inside Mailcrane. */
internal fun openLink(
    context: Context,
    uri: Uri,
) {
    val intent =
        when (uri.scheme?.lowercase()) {
            "mailto" -> Intent(Intent.ACTION_SENDTO, uri)
            "https", "http" -> Intent(Intent.ACTION_VIEW, uri).addCategory(Intent.CATEGORY_BROWSABLE)
            else -> return
        }
    try {
        context.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    } catch (_: ActivityNotFoundException) {
        // No app can open it; nothing to do.
    }
}

/**
 * The full date and time for [epochSeconds] in [zone] and [locale]. Empty for a date outside the
 * years 1 to 9999 (the value comes from the message and may be anything).
 */
internal fun formatFullDate(
    epochSeconds: Long,
    zone: ZoneId,
    locale: Locale,
): String =
    try {
        val seconds = epochSeconds.coerceIn(Instant.MIN.epochSecond, Instant.MAX.epochSecond)
        val time = Instant.ofEpochSecond(seconds).atZone(zone)
        if (time.year !in 1..9999) {
            ""
        } else {
            DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM, FormatStyle.SHORT).withLocale(locale).format(time)
        }
    } catch (_: DateTimeException) {
        ""
    } catch (_: ArithmeticException) {
        ""
    }

// Web links (with a scheme or starting "www.") and email addresses. Deliberately strict, so plain
// words with dots aren't turned into links.
private val LINK =
    Regex("""(?i)\b(?:https?://|www\.)[^\s<>"]+|[A-Z0-9._%+-]+@[A-Z0-9-]+(?:\.[A-Z0-9-]+)*\.[A-Z]{2,}\b""")

/** Punctuation that usually ends a sentence rather than a link. */
private const val TRAILING = ".,;:!?)]}'\""

/**
 * [text] with web links and email addresses made into links. A tap calls [onClick] with the URL:
 * `https://…` for "www." links and `mailto:…` for addresses.
 */
internal fun linkify(
    text: String,
    styles: TextLinkStyles? = null,
    onClick: (String) -> Unit,
): AnnotatedString =
    buildAnnotatedString {
        append(text)
        for (match in LINK.findAll(text)) {
            var end = match.range.last + 1
            while (end > match.range.first && text[end - 1] in TRAILING) end--
            if (end <= match.range.first) continue
            val found = text.substring(match.range.first, end)
            val url =
                when {
                    found.contains("://") -> found
                    found.startsWith("www.", ignoreCase = true) -> "https://$found"
                    else -> "mailto:$found"
                }
            addLink(
                LinkAnnotation.Clickable(url, styles) { onClick(url) },
                match.range.first,
                end,
            )
        }
    }

/**
 * Message shortcuts with a hardware keyboard (M4-13): Ctrl/⌘+R reply, Ctrl/⌘+Shift+R reply all,
 * Ctrl/⌘+Shift+F forward, E archive, Delete or Backspace delete.
 */
private fun Modifier.messageShortcuts(
    enabled: Boolean,
    actions: MessageActions,
    onReply: (ReplyKind) -> Unit,
): Modifier =
    onKeyEvent { e ->
        if (!enabled || e.type != KeyEventType.KeyDown) return@onKeyEvent false
        val command = e.isCtrlPressed || e.isMetaPressed
        when {
            command && e.isShiftPressed && e.key == Key.R -> onReply(ReplyKind.REPLY_ALL)
            command && e.isShiftPressed && e.key == Key.F -> onReply(ReplyKind.FORWARD)
            command && e.key == Key.R -> onReply(ReplyKind.REPLY)
            !command && e.key == Key.E -> actions.onArchive()
            !command && (e.key == Key.Delete || e.key == Key.Backspace) -> actions.onDelete()
            else -> return@onKeyEvent false
        }
        true
    }

/** A reply button's icon, and the space between it and its label side by side. */
private val REPLY_ICON = 18.dp
private val REPLY_GAP = 8.dp

/** The test tag on a reply button whose icon is stacked above its label (#1050). */
internal const val REPLY_STACKED = "reply-stacked"

/**
 * Whether a reply button stacks its icon above its label (#1050): when the label on one line, the icon and the gap
 * between them are wider than the button may be. In the reply bar's `FlowRow` that is a button wider than the whole
 * bar; one that merely doesn't fit beside the others moves to the next line instead.
 */
internal fun stacksIcon(
    labelWidth: Dp,
    maxWidth: Dp,
): Boolean = labelWidth + REPLY_ICON + REPLY_GAP > maxWidth

/**
 * The pieces of [text] that can't be wrapped: what lies between its line-break opportunities in [locale] (spaces,
 * hyphens, between CJK characters), so a label is measured where Text would wrap it (#1127 self-review).
 */
internal fun unbreakable(
    text: String,
    locale: Locale,
): List<String> = lineSegments(text, locale).map { it.trim() }.filter { it.isNotEmpty() }

/** [text] cut at its line-break opportunities in [locale], each segment with its trailing space or hyphen. */
internal fun lineSegments(
    text: String,
    locale: Locale,
): List<String> {
    val breaks = BreakIterator.getLineInstance(locale).apply { setText(text) }
    val segments = mutableListOf<String>()
    var start = breaks.first()
    var end = breaks.next()
    while (end != BreakIterator.DONE) {
        segments += text.substring(start, end)
        start = end
        end = breaks.next()
    }
    return segments
}

/**
 * The lines a shortened label is drawn on (#1155 review): [segments] joined greedily while a line, measured by
 * [width] in px, fits in [widthPx]. A segment too wide on its own gets a line of its own, which is then ellipsized,
 * so only it is shortened and every other word stays whole ("Allen" / "antwo…", never "Allen a…").
 */
internal fun cutLabelLines(
    segments: List<String>,
    widthPx: Int,
    width: (String) -> Int,
): List<String> {
    val lines = mutableListOf<String>()
    var line = ""
    for (segment in segments) {
        val longer = line + segment
        if (line.isBlank() || width(longer.trim()) <= widthPx) {
            line = longer
        } else {
            lines += line.trim()
            line = segment
        }
    }
    if (line.isNotBlank()) lines += line.trim()
    return lines
}

/**
 * The size a shortened label is drawn at: [REPLY_MIN_FONT], or the theme's own size when that's already smaller or
 * not in sp, so cutting never draws a label larger than it was (#1155 review).
 */
internal fun cutFontSize(full: TextUnit): TextUnit =
    when {
        full.isUnspecified -> REPLY_MIN_FONT
        full.isSp && full.value > REPLY_MIN_FONT.value -> REPLY_MIN_FONT
        else -> full
    }

/**
 * The size a stacked label is drawn at (#1127): [full], or a whole number of sp less, down to [REPLY_MIN_FONT], the
 * largest at which its widest unbreakable piece ([widest], in px at a size) fits in [widthPx]. Null when none fits
 * even at the smallest: the label is then shortened ([ShrunkLabel]). A size not in sp isn't stepped down.
 */
internal fun labelFontSize(
    full: TextUnit,
    widthPx: Int,
    widest: (TextUnit) -> Int,
): TextUnit? {
    if (!full.isSp) return full.takeIf { widest(it) <= widthPx }
    var size = full.value
    while (widest(size.sp) > widthPx) {
        if (size <= REPLY_MIN_FONT.value) return null
        size = maxOf(size - 1f, REPLY_MIN_FONT.value)
    }
    return size.sp
}

/**
 * A stacked label with a piece wider than its button even at [REPLY_MIN_FONT] (#1127: "Forward" in a 64 dp
 * button). It's drawn on [lines] ([cutLabelLines]), each on one line: only a piece too wide for any line is
 * shortened with an ellipsis, and the other words stay whole (#1155 review). [onCut] lets the button give the whole
 * label to TalkBack and a long-press ([ReplyButton]). Never broken mid-word ("Forwa / rd", #995).
 */
@Composable
internal fun ShrunkLabel(
    text: String,
    lines: List<String>,
    fontSize: TextUnit,
    onCut: (Boolean) -> Unit,
) {
    // Which lines are ellipsized: the label is cut while any is.
    val ellipsized = remember(text, lines) { mutableStateMapOf<Int, Boolean>() }
    var cut by remember(text, lines) { mutableStateOf(false) }
    // Back to a label that fits (a rotation, a smaller font): the button's long-press goes with it.
    DisposableEffect(text) { onDispose { onCut(false) } }
    lines.forEachIndexed { i, line ->
        Text(
            line,
            textAlign = TextAlign.Center,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            fontSize = fontSize,
            onTextLayout = { layout ->
                ellipsized[i] = layout.lineCount > 0 && layout.isLineEllipsized(layout.lineCount - 1)
                val now = ellipsized.values.any { it }
                if (now != cut) {
                    cut = now
                    onCut(now)
                }
            },
        )
    }
}

/** The smallest a reply label shrinks to before it is shortened instead (#1127). */
private val REPLY_MIN_FONT = 10.sp

/** The longest body the unsubscribe dialog sends with one tap; a longer one goes through compose (#1089 review). */
private const val MAX_DIRECT_BODY = 200

/** Failures where the message isn't where it was: Back comes first (#748, #979). */
private val GONE_KINDS =
    setOf(
        SyncErrorKind.MESSAGE_GONE,
        SyncErrorKind.MESSAGE_MOVED,
        SyncErrorKind.MESSAGE_IN_TRASH,
        SyncErrorKind.MESSAGE_IN_SPAM,
    )

/** "Delete this message for good?" for the open message (#1068): it's in Trash, so nothing can undo it. */
@Composable
private fun DeleteThisForGoodDialog(
    onConfirm: () -> Unit,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.message_delete_forever_title)) },
        text = { Text(stringResource(R.string.message_delete_forever_text)) },
        confirmButton = {
            TextButton(onClick = onConfirm, modifier = Modifier.testTag("delete-for-good")) {
                Text(stringResource(R.string.bulk_delete_forever_confirm), color = MaterialTheme.colorScheme.error)
            }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.message_move_cancel)) } },
    )
}
