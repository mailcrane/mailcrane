package app.mailcrane.ui.message

import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.content.res.Resources
import android.icu.text.BreakIterator
import android.net.Uri
import android.os.Build
import android.text.format.Formatter
import androidx.activity.compose.LocalActivity
import androidx.annotation.DrawableRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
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
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isCtrlPressed
import androidx.compose.ui.input.key.isMetaPressed
import androidx.compose.ui.input.key.isShiftPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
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
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.onLongClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.fragment.app.FragmentActivity
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.AttachmentInfo
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.ImageTrustOffer
import app.mailcrane.core.InlinePart
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.PrintLabels
import app.mailcrane.core.Priority
import app.mailcrane.core.ReplyKind
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.TrackerInfo
import app.mailcrane.core.TrustKind
import app.mailcrane.security.CryptoUi
import app.mailcrane.security.DeviceAuth
import app.mailcrane.security.PROMPT_SHOWS_WITHIN_MS
import app.mailcrane.settings.MarkReadMode
import app.mailcrane.settings.pgpRetryRefusedText
import app.mailcrane.ui.components.CollectPending
import app.mailcrane.ui.components.ColourFlagSheet
import app.mailcrane.ui.components.MailcraneTopBar
import app.mailcrane.ui.compose.ComposePrefill
import app.mailcrane.ui.compose.MailtoResult
import app.mailcrane.ui.compose.ReplyRequest
import app.mailcrane.ui.compose.parseMailto
import app.mailcrane.ui.folders.folderName
import app.mailcrane.ui.folders.takesMoves
import app.mailcrane.ui.messagelist.BlockSenderSheet
import app.mailcrane.ui.messagelist.accountLabels
import app.mailcrane.ui.messagelist.errorText
import app.mailcrane.ui.messagelist.shownSubject
import app.mailcrane.ui.text.StripBidiOnCopy
import app.mailcrane.ui.text.addressLabel
import app.mailcrane.ui.text.drawsAsNothing
import app.mailcrane.ui.text.isolate
import app.mailcrane.ui.text.ltrIsolate
import app.mailcrane.ui.text.subjectDirection
import app.mailcrane.ui.text.visibleName
import app.mailcrane.ui.theme.LocalDarkMessageBodies
import app.mailcrane.ui.theme.LocalDarkTheme
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import java.time.DateTimeException
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.util.Locale
import kotlin.math.roundToInt

/** Message [messageId], opened from the list. */
@Composable
fun MessageScreen(
    messageId: Long,
    onBack: () -> Unit,
    folders: List<FolderSummary> = emptyList(),
    /**
     * The screen's account. Archive and Delete hand their Undo over as the message's own account, from the core;
     * this one stands in only until the message is read (#1008, #1068). Not the message's account for one opened
     * from a search of every account (#1785, #1786).
     */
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
    /**
     * Opens folder [Long] of account [Long] (#1856), where a message of another account than the screen's was found
     * to have moved.
     */
    onOpenAccountFolder: (Long, Long) -> Unit = { _, _ -> },
    onReply: (ReplyRequest) -> Unit = {},
    onComposeTo: (ComposePrefill) -> Unit = {},
    /**
     * Every account: the open message's own is looked up here by its id (#1785), to send its unsubscribe email
     * from and name in the confirm.
     */
    accounts: List<AccountSummary> = emptyList(),
    /**
     * Another account's folders (#1786), for Move and the Moved-to notice of a message of that account: read, then
     * again as they change (#1856).
     */
    foldersOf: (Long) -> Flow<List<FolderSummary>> = { emptyFlow() },
    /**
     * Create rule, from the open message [Long]: the caller reads what the rule starts with and files it under the
     * message's own account (#1856, #2334).
     */
    onCreateRule: ((Long) -> Unit)? = null,
    viewModel: MessageViewModel =
        hiltViewModel<MessageViewModel, MessageViewModel.Factory>(
            key = "message-$messageId",
            creationCallback = { factory -> factory.create(messageId, markWhenShown = false) },
        ),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    // Decrypted attachments go when the message leaves the screen (#526), not when the mailbox does. A rotation
    // keeps the core's decrypted copy (#1514): the new screen reads the same message again at once.
    val activity = LocalActivity.current
    DisposableEffect(viewModel) {
        onDispose {
            viewModel.closeDecryptedAttachments(keepOpened = activity?.isChangingConfigurations == true)
        }
    }
    val context = LocalContext.current
    val snackbar = remember { SnackbarHostState() }
    val snackbarScope = rememberCoroutineScope()
    val resources = LocalResources.current
    // An unsubscribe email the dialog can send straight away (#1057): only from the message's own account, never
    // the screen's (#1785); when that isn't known, the dialog's Unsubscribe opens compose as before.
    val unsubscriber: UnsubscribeSendViewModel = hiltViewModel()
    val unsubscribeSending by unsubscriber.sending.collectAsStateWithLifecycle()
    val unsubscribeSent by unsubscriber.sent.collectAsStateWithLifecycle()
    val unsubscribeFailed by unsubscriber.failed.collectAsStateWithLifecycle()
    val composeTo by rememberUpdatedState(onComposeTo)
    val open = state as? MessageState.Ready
    // Share and Print need the body (#1407).
    val downloaded = open != null && open.message.body !is MessageBody.NotDownloaded
    // Back from the share sheet or the print dialog (#1407 QA): Share and Print take a tap again. Until then a second
    // quick tap, landing while the sheet opens, opens no second one.
    LifecycleEventEffect(Lifecycle.Event.ON_PAUSE) { viewModel.onScreenPaused() }
    LifecycleEventEffect(Lifecycle.Event.ON_STOP) { viewModel.onScreenStopped() }
    LifecycleEventEffect(Lifecycle.Event.ON_START) { viewModel.onScreenStarted() }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { viewModel.onScreenResumed() }
    // Sent (to the outbox or out): its action isn't offered again, even after a refresh (#1089 review).
    LaunchedEffect(open?.message?.id, unsubscribeSent) {
        open?.message?.id?.let { if (it in unsubscribeSent) viewModel.emailUnsubscribeSent() }
    }
    // Not sent (#3162): the sender's page is offered instead, when there is one, even after a reload.
    LaunchedEffect(open?.message?.id, unsubscribeFailed) {
        open?.message?.id?.let { if (it in unsubscribeFailed) viewModel.emailUnsubscribeFailed() }
    }
    // An account that can't send has its sender's page offered before an email (#3162); an unknown one can.
    val unsubscribeCanEmail = open?.let { canEmailUnsubscribe(it.message, accounts) } ?: true
    val unsubscribeEmail =
        open?.let { ready ->
            val mailto = ready.unsubscribe?.mailto ?: return@let null
            val direct = directUnsubscribeFor(ready.message, mailto, accounts) ?: return@let null
            UnsubscribeEmail(
                from = direct.from,
                subject = direct.prefill.subject,
                body = direct.prefill.body,
                onSend = {
                    val webPage = ready.unsubscribe?.webUrl != null
                    unsubscriber.send(ready.message.id, direct.accountId, direct.prefill, webPage)
                },
                onEdit = { composeTo(direct.prefill) },
            )
        }
    // Move offers the message's own account's folders (#1786), read for a message of another account. The list is
    // kept with its account and used only for that account's message, so another account's never shows, not even
    // for the frame before the next read starts.
    // The same for the Moved-to notice of a message that moved (#1856): its folder is in the message's account.
    val failed = state as? MessageState.Failed
    val messageAccount = open?.message?.accountId ?: failed?.account ?: 0L
    val readFolders by produceState<Pair<Long, List<FolderSummary>>?>(null, messageAccount, accountId) {
        value = null
        if (messageAccount > 0 && messageAccount != accountId) {
            foldersOf(messageAccount).collect { value = messageAccount to it }
        }
    }
    val ownFolders = foldersReadFor(messageAccount, readFolders)
    val messageFolders =
        when {
            open != null -> moveFoldersFor(open.message, accountId, folders, ownFolders)
            failed != null -> listOfNotNull(movedToFolder(failed, accountId, folders, ownFolders))
            else -> folders
        }
    // Create rule files under the message's own account (#1856).
    val ruleAccount = open?.let { ruleAccountFor(it.message, accountId, folders, accounts) }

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
                snackbar.showSnackbar(resources.getString(actionRefusalText(effect.reason)))
            is MessageEffect.BlockRefused -> snackbar.showSnackbar(resources.getString(effect.text))
            // The prefill carries the message's own account (#1785), set when the effect was made.
            is MessageEffect.ComposeUnsubscribe -> onComposeTo(effect.prefill)
            is MessageEffect.OpenAttachment ->
                if (!openAttachment(context, effect.file, effect.mimeType)) {
                    snackbar.showSnackbar(resources.getString(R.string.attachment_cant_open))
                }
            MessageEffect.AttachmentCantOpen ->
                snackbar.showSnackbar(resources.getString(R.string.attachment_cant_open))
            MessageEffect.AttachmentNeedsUnlock, MessageEffect.StillLocked, MessageEffect.ScreenLockMissing,
            MessageEffect.AttachmentKeysUnavailable, MessageEffect.UnlockBusy, MessageEffect.AttachmentSaved,
            is MessageEffect.AttachmentNotSaved,
            -> snackbar.showSnackbar(resources.getString(attachmentNoticeText(effect)))
            MessageEffect.TrustFailed ->
                snackbar.showSnackbar(resources.getString(R.string.message_images_trust_failed))
            is MessageEffect.OpenLink ->
                followLink(
                    effect.url,
                    open?.message?.accountId,
                    context,
                    composeTo,
                    cantOpen = { snackbar.showSnackbar(resources.getString(R.string.link_cant_open)) },
                ) {
                    snackbar.showSnackbar(resources.getString(R.string.share_link_refused))
                }
            is MessageEffect.OpenUnsubscribePage ->
                if (!openLink(context, Uri.parse(effect.url))) {
                    snackbar.showSnackbar(resources.getString(R.string.link_cant_open))
                }
            is MessageEffect.Unsubscribed ->
                snackbar.showSnackbar(resources.unsubscribeNoticeText(effect.outcome, effect.hasOtherWay))
            is MessageEffect.Share ->
                if (!shareMessage(
                        context,
                        effect.subject,
                        effect.text,
                        resources.getString(R.string.message_share_chooser),
                    )
                ) {
                    viewModel.shareNotOpened()
                }
            is MessageEffect.Print ->
                printMessage(
                    context = context,
                    document = effect.document,
                    jobName = printJobName(effect.subject, resources.getString(R.string.message_print_untitled)),
                    allowRemote = effect.allowRemote,
                    inlinePart = { contentId -> viewModel.printInlinePart(effect, contentId) },
                    onNotStarted = { viewModel.printNotStarted(effect) },
                    onTimedOut = {
                        snackbarScope.launch {
                            snackbar.showSnackbar(resources.getString(R.string.message_print_timed_out))
                        }
                    },
                    onStarted = { viewModel.printDialogOpened(effect) },
                    stillWanted = { viewModel.printStillWanted(effect) },
                )
        }
    }
    // Attachments (M2-04): open in another app (asking first for risky types) or save a copy.
    val attachments = rememberAttachmentHandlers(viewModel)
    val linkPreview by viewModel.linkPreview.collectAsStateWithLifecycle()
    linkPreview?.let { preview ->
        LinkPreviewDialog(
            preview = preview,
            onOpen = viewModel::openPreviewedLink,
            onDismiss = viewModel::dismissLinkPreview,
            onCopyFailed = {
                snackbarScope.launch { snackbar.showSnackbar(resources.getString(R.string.link_cant_copy)) }
            },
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
    // "Block sender" (#3025), from the menu or the sender's details; gone with the message, as the colours above.
    val blockCandidates by viewModel.blockCandidates.collectAsStateWithLifecycle()
    var blocking by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(viewModel, ready?.message?.id) { ready?.message?.let { viewModel.readBlockCandidates(it) } }
    LaunchedEffect(ready == null) { if (ready == null) blocking = false }
    if (blocking && ready != null && blockCandidates.isNotEmpty()) {
        BlockSenderSheet(
            candidates = blockCandidates,
            accountNames = remember(accounts) { accountLabels(accounts) },
            onBlock = {
                blocking = false
                viewModel.block(it)
            },
            onDismiss = { blocking = false },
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
    val quoteShownFor by viewModel.quoteShownFor.collectAsStateWithLifecycle()
    val plainShown by viewModel.plainShown.collectAsStateWithLifecycle()
    // A calendar invite's answer (#263): its own view model. MailHome offers its Undo; the card shows the core's
    // answer, read again once the answer is queued or undone.
    val invites: InviteViewModel = hiltViewModel()
    val inviteWaiting by invites.replies.waiting.collectAsStateWithLifecycle()
    // J/K swaps the message (and its view model) in this same slot: the re-read goes to the one now shown.
    RereadOnInviteChange(invites.replies, open?.message?.id) { viewModel.reread() }
    LaunchedEffect(open?.message) { open?.message?.let { invites.replies.cardRead(it.id) } }
    // Answered from the message's own account, never the screen's (#1785): without one, the card has no buttons.
    val inviteAnswering =
        open?.message?.takeIf { it.invite != null && it.accountId > 0 }?.let { m ->
            InviteAnswering(
                waiting = m.id in inviteWaiting,
                onAnswer = { answer, text -> invites.answer(m.id, m.accountId, answer, text) },
            )
        }
    // A read receipt's Send and Don't send (#264): its own view model. Only these taps send one, never opening the
    // message. Answered from the message's own account, as an invite (#1785): without one, no banner.
    val receipts: ReadReceiptViewModel = hiltViewModel()
    val receiptsAnswered by receipts.answered.collectAsStateWithLifecycle()
    val receiptsWaiting by receipts.waiting.collectAsStateWithLifecycle()
    LaunchedEffect(receipts) {
        receipts.failures.collect { snackbar.showSnackbar(resources.getString(R.string.receipt_failed)) }
    }
    // Say what the tap did (#2572): the card goes either way.
    LaunchedEffect(receipts) {
        receipts.answers.collect {
            val text = if (it.sent) R.string.receipt_sent else R.string.receipt_declined
            snackbar.showSnackbar(resources.getString(text))
        }
    }
    val receiptAnswering =
        open?.message?.takeIf { it.accountId > 0 && receiptOffer(it, receiptsAnswered) != null }?.let { m ->
            ReceiptAnswering(
                waiting = m.id in receiptsWaiting,
                onSend = { receipts.send(m.id, m.accountId) },
                onDecline = { receipts.decline(m.id, m.accountId) },
            )
        }
    MessageContent(
        state = state,
        onBack = onBack,
        quoteShownFor = quoteShownFor,
        onToggleQuote = viewModel::toggleQuote,
        plainShown = PlainShown.from(plainShown),
        onShowMorePlain = viewModel::showMorePlain,
        onUnsnooze = viewModel::unsnooze,
        onOpenAttachment = attachments.open,
        onSaveAttachment = attachments.save,
        onUnlockBody = attachments.unlockBody,
        snackbar = snackbar,
        folders = messageFolders,
        onOpenFolder = { account, folder ->
            if (account == null || account == accountId) onOpenFolder(folder) else onOpenAccountFolder(account, folder)
        },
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
                onBlockSender = { blocking = true }.takeIf { blockCandidates.isNotEmpty() },
                // Share and Print need the body (#1407): hidden until it's downloaded.
                onShare = viewModel::share.takeIf { downloaded },
                onPrint =
                    open?.takeIf { downloaded }?.let { ready ->
                        { viewModel.print(printLabels(resources, ready.message.date)) }
                    },
                onCreateRule =
                    onCreateRule?.takeIf { ruleAccount != null }?.let { create ->
                        {
                            // The stored address, also where the header hides it for claiming another
                            // organisation by itself (#2672 review), so such mail can still be filed.
                            // A sender with hidden characters leaves only the sender out (#2860 review): the sheet
                            // can still match the list or the subject.
                            (state as? MessageState.Ready)?.message?.let { ready -> create(ready.id) }
                        }
                    },
            ),
        onUnsubscribe = { viewModel.unsubscribe(unsubscribeCanEmail) },
        unsubscribeEmail = unsubscribeEmail,
        unsubscribeCanEmail = unsubscribeCanEmail,
        unsubscribeSending = open?.message?.id in unsubscribeSending,
        onRetry = viewModel::load,
        onLoadRemoteImages = viewModel::loadRemoteImages,
        onTrustImages = viewModel::trustImages,
        inlinePart = viewModel::inlinePart,
        onOpenLink = { viewModel.onLinkTapped(it.toString()) },
        invite = inviteAnswering,
        receipt = receiptAnswering,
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
    /** The message's account can send its unsubscribe email (#3162); else its web page is offered first. */
    unsubscribeCanEmail: Boolean = true,
    unsubscribeSending: Boolean = false,
    onUnsnooze: () -> Unit = {},
    onOpenAttachment: (AttachmentInfo) -> Unit = {},
    onSaveAttachment: (AttachmentInfo) -> Unit = {},
    /**
     * Opens the folder the message was found to have moved to (#979): the message's account when it isn't the
     * screen's (#1856, null when it is), and the folder.
     */
    onOpenFolder: (Long?, Long) -> Unit = { _, _ -> },
    /**
     * The message whose quoted text is shown, and its toggle (#1376). The screen passes its view model's, which
     * outlives the move into or out of the two-pane layout (#1603 QA). Without a toggle, it's held here.
     */
    quoteShownFor: Long? = null,
    onToggleQuote: ((Long) -> Unit)? = null,
    /**
     * How much of a huge plain body is shown, and its "Show the rest" (#2250 QA). The screen passes its view model's,
     * which outlives a rotation's re-read and the move into the two-pane layout. Without a callback, it's held here.
     */
    plainShown: PlainShown = PlainShown(),
    onShowMorePlain: ((Long, Boolean) -> Unit)? = null,
    /** "Always show images" from the banner's menu (#555). */
    onTrustImages: (TrustKind) -> Unit = {},
    /** Accept, Maybe and Decline on a calendar invite's card (#263); null shows the card without them. */
    invite: InviteAnswering? = null,
    /** Send and Don't send on a read receipt request (#264); null shows no banner. */
    receipt: ReceiptAnswering? = null,
    /** The crypto banner's Unlock (#2764): null offers none. */
    onUnlockBody: (() -> Unit)? = null,
) {
    // The message whose header is expanded (#1361), held here and not in the header: a re-show reads the
    // message again through the loading state, which takes the header out (#1367 review). Kept across a
    // rotation; the next message opens compact.
    var expandedFor by rememberSaveable { mutableStateOf<Long?>(null) }
    // The message whose quoted text is shown (#1376), when the caller doesn't hold it: here for the same reason.
    var localQuoteShownFor by rememberSaveable { mutableStateOf<Long?>(null) }
    val shownQuoteFor = if (onToggleQuote != null) quoteShownFor else localQuoteShownFor
    val toggleQuote: (Long) -> Unit =
        onToggleQuote ?: { id -> localQuoteShownFor = if (localQuoteShownFor == id) null else id }
    // How much of a huge plain body is shown (#2250 QA), when the caller doesn't hold it: here, above the loading
    // state a rotation goes through, for the same reason.
    var localPlainShown by rememberSaveable(stateSaver = PlainShown.Saver) { mutableStateOf(PlainShown()) }
    val shownPlain = if (onShowMorePlain != null) plainShown else localPlainShown
    val showMorePlain: (Long, Boolean) -> Unit =
        onShowMorePlain ?: { id, quoted -> localPlainShown = localPlainShown.more(id, quoted) }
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
            // The bar's own width, not the screen's, so the two-pane reader's pane is right too (#1458), less the
            // side insets it pads itself by. Read here: the actions' RowScope can't reach the width.
            WithTopBarWidth { barWidth ->
                MailcraneTopBar(
                    title = {},
                    actions = {
                        if (state is MessageState.Ready) {
                            MessageToolbarActions(
                                flagged = state.message.isFlagged,
                                moveTargets = folders.filter { it.id != state.message.folderId && it.takesMoves },
                                actions = actions,
                                barWidth = barWidth,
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
            }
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
                                Text(stringResource(text, isolate(name)))
                                // Opens that folder's list, never the message there (#979, #980).
                                TextButton(onClick = { onOpenFolder(state.account, movedTo.id) }) {
                                    Text(stringResource(R.string.message_go_to_folder, isolate(name)))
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
                        expandedFor == state.message.id,
                        { id -> expandedFor = if (expandedFor == id) null else id },
                        shownQuoteFor == state.message.id,
                        toggleQuote,
                        onLoadRemoteImages,
                        inlinePart,
                        onOpenLink,
                        onUnsubscribe,
                        unsubscribeEmail,
                        unsubscribeSending,
                        onUnsnooze,
                        onOpenAttachment,
                        onSaveAttachment,
                        onTrustImages,
                        invite,
                        receipt,
                        unsubscribeCanEmail = unsubscribeCanEmail,
                        plainShown = shownPlain,
                        onShowMorePlain = showMorePlain,
                        onUnlockBody = onUnlockBody,
                        // Moves the message to Trash: not while a wake locks this copy, as in the menu.
                        onBlockSender = actions.onBlockSender.takeUnless { state.snooze?.copyLocked == true },
                    )
            }
        }
    }
}

@Composable
private fun Message(
    state: MessageState.Ready,
    headerExpanded: Boolean,
    onToggleHeader: (Long) -> Unit,
    quoteShown: Boolean,
    onToggleQuote: (Long) -> Unit,
    onLoadRemoteImages: () -> Unit,
    inlinePart: (String) -> InlinePart?,
    onOpenLink: (Uri) -> Unit,
    onUnsubscribe: () -> Unit,
    unsubscribeEmail: UnsubscribeEmail?,
    unsubscribeSending: Boolean,
    onUnsnooze: () -> Unit,
    onOpenAttachment: (AttachmentInfo) -> Unit = {},
    onSaveAttachment: (AttachmentInfo) -> Unit = {},
    onTrustImages: (TrustKind) -> Unit = {},
    invite: InviteAnswering? = null,
    receipt: ReceiptAnswering? = null,
    unsubscribeCanEmail: Boolean = true,
    plainShown: PlainShown? = null,
    onShowMorePlain: (Long, Boolean) -> Unit = { _, _ -> },
    /** The crypto banner's Unlock (#2764): null offers none. */
    onUnlockBody: (() -> Unit)? = null,
    onBlockSender: (() -> Unit)? = null,
) {
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).testTag(MESSAGE_SCROLL)) {
        MessageBodyContent(
            state,
            headerExpanded,
            onToggleHeader,
            quoteShown,
            onToggleQuote,
            onLoadRemoteImages,
            inlinePart,
            onOpenLink,
            onUnsubscribe,
            unsubscribeEmail,
            unsubscribeSending,
            onUnsnooze,
            onOpenAttachment,
            onSaveAttachment,
            onTrustImages,
            invite,
            receipt,
            unsubscribeCanEmail = unsubscribeCanEmail,
            plainShown = plainShown,
            onShowMorePlain = onShowMorePlain,
            onUnlockBody = onUnlockBody,
            onBlockSender = onBlockSender,
        )
    }
}

/**
 * A message's header, banners, body and attachments, as the reader shows them; shared with a conversation's
 * expanded messages (#1383). It never scrolls by itself: the reader wraps it in a scrolling column, and inside a
 * conversation's lazy list a scroll of its own would be measured with an infinite height and throw.
 */
@Composable
internal fun MessageBodyContent(
    state: MessageState.Ready,
    headerExpanded: Boolean,
    onToggleHeader: (Long) -> Unit,
    quoteShown: Boolean,
    onToggleQuote: (Long) -> Unit,
    onLoadRemoteImages: () -> Unit,
    inlinePart: (String) -> InlinePart?,
    onOpenLink: (Uri) -> Unit,
    onUnsubscribe: () -> Unit,
    unsubscribeEmail: UnsubscribeEmail?,
    unsubscribeSending: Boolean,
    onUnsnooze: () -> Unit,
    onOpenAttachment: (AttachmentInfo) -> Unit = {},
    onSaveAttachment: (AttachmentInfo) -> Unit = {},
    /**
     * "Always show images" from the banner's menu (#555); null leaves the menu out. A conversation's card passes
     * null: like unsubscribe, the menu is the full reader's, and "Show images" still works in the card.
     */
    onTrustImages: ((TrustKind) -> Unit)? = null,
    /** Answering the message's calendar invite (#263); a conversation's card passes null: the full reader answers. */
    invite: InviteAnswering? = null,
    /**
     * Answering the message's read receipt request (#264); null shows no banner. A conversation's card passes null:
     * the full reader answers, as for an invite.
     */
    receipt: ReceiptAnswering? = null,
    /**
     * Whether an HTML body's page has its own height yet (#2225 QA, #2272), from [SafeWebView]'s onLaidOut; a
     * conversation's card holds the cards below it from counting as seen until it does, and isn't seen itself. While
     * the quoted part is open, its page's height counts too.
     */
    onBodyLaidOut: (LaidOut) -> Unit = {},
    /** The message's account can send its unsubscribe email (#3162); else its web page is offered first. */
    unsubscribeCanEmail: Boolean = true,
    /**
     * How much of a huge plain body is shown, and its "Show the rest" (#2250 QA), held by the reader; null holds it
     * in the body itself, as a conversation's card does.
     */
    plainShown: PlainShown? = null,
    onShowMorePlain: (Long, Boolean) -> Unit = { _, _ -> },
    /** The crypto banner's Unlock (#2764): null offers none. */
    onUnlockBody: (() -> Unit)? = null,
    /** "Block sender" in the sender's details (#3025); null, as in a conversation's card, shows none. */
    onBlockSender: (() -> Unit)? = null,
) {
    val message = state.message
    Headers(message, headerExpanded, onBlockSender) { onToggleHeader(message.id) }
    DisplayNameBanner(message.senderCheck?.displayNameWarning)
    // Drawn here, in native UI outside the content, so a message can't imitate it (#529); behind the crypto flag.
    if (CryptoUi.enabled) CryptoBanner(cryptoBannerFor(message), onUnlockBody)
    message.invite?.let { InviteCardView(it, invite?.waiting == true, invite?.onAnswer) }
    receipt?.let { answering -> message.receiptRequest?.let { ReadReceiptBanner(it, answering) } }
    state.unsubscribe?.let {
        UnsubscribeAction(
            it,
            unsubscribeMethod(it, unsubscribeCanEmail),
            state.unsubscribing,
            onUnsubscribe,
            unsubscribeEmail,
            unsubscribeSending,
        )
    }
    state.snooze?.let { SnoozedBanner(it, onUnsnooze) }
    val trackers = (message.body as? MessageBody.Html)?.trackers.orEmpty()
    if (trackers.isNotEmpty()) TrackersIndicator(trackers)
    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
    if (state.showRemoteBanner) {
        RemoteImagesBanner(onLoadRemoteImages, message.imageTrustOffer.takeIf { onTrustImages != null }) {
            onTrustImages?.invoke(it)
        }
    }
    when (val body = message.body) {
        is MessageBody.Plain -> {
            // Text only (#667): an unauthenticated S/MIME body gets no links, so altered content can't plant one.
            val links = message.crypto?.textOnly != true
            val shown = plainShown?.of(message.id)
            PlainBody(body.text, onOpenLink, links = links, shownChars = shown?.body) {
                onShowMorePlain(message.id, false)
            }
            QuotedPart(body.quoted, quoteShown, { onToggleQuote(message.id) }) {
                PlainBody(it, onOpenLink, MESSAGE_QUOTED_PLAIN, links, shown?.quoted) {
                    onShowMorePlain(message.id, true)
                }
            }
        }
        is MessageBody.Html -> {
            val dark = LocalDarkTheme.current
            val darken = darkenMessageBody()
            val webView = @Composable { html: String, tag: String, m: Modifier, laidOut: (LaidOut) -> Unit ->
                SafeWebView(
                    html = html,
                    allowRemote = state.remoteShown,
                    inlinePart = inlinePart,
                    onOpenLink = onOpenLink,
                    modifier = m.fillMaxWidth().testTag(tag),
                    darken = darken,
                    pageLoad = state.pageLoad,
                    onLaidOut = laidOut,
                )
            }
            val document = @Composable { html: String, tag: String, laidOut: (LaidOut) -> Unit ->
                if (dark && !darken) {
                    // Most HTML mail assumes a white page: show it on a light "paper" card in dark mode.
                    Surface(
                        shape = RoundedCornerShape(12.dp),
                        color = androidx.compose.ui.graphics.Color.White,
                        modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp),
                    ) { webView(html, tag, Modifier.padding(4.dp), laidOut) }
                } else {
                    webView(html, tag, Modifier, laidOut)
                }
            }
            // The card has its height only once its page has, and its quote's page too while the quote is open
            // (#2225 review): opening it holds the cards below until it's drawn; a closed quote has none to wait for.
            // Plain fields, not state: each page tells as it changes, and the card does when the quote opens or closes.
            val laidOut = remember { BodyLaidOut() }
            val quoteOpen = quoteShown && body.quotedHtml != null
            // Before the pages' own effects, which run in the order they were composed.
            SideEffect { laidOut.quoteOpen = quoteOpen }
            document(body.html, "message-html") {
                laidOut.page = it
                onBodyLaidOut(laidOut.now)
            }
            QuotedPart(body.quotedHtml, quoteShown, { onToggleQuote(message.id) }) {
                document(it, MESSAGE_QUOTED_HTML) { quote ->
                    laidOut.quote = quote
                    onBodyLaidOut(laidOut.now)
                }
            }
            SideEffect { onBodyLaidOut(laidOut.now) }
        }
        // The view model downloads the body before showing the message.
        MessageBody.NotDownloaded -> {}
    }
    if (message.attachments.isNotEmpty()) Attachments(message.attachments, onOpenAttachment, onSaveAttachment)
}

/**
 * The subject, sender, recipients and date. Compact at first (#1361), so at a large font size the header doesn't
 * fill the screen: the subject in at most three lines, the sender's name, To and Cc on one line each, all ellipsized
 * at their logical end, and the date, never cut (its time is at the end). The sender's address is never cut: on
 * its own line when compact, in `From Name <address>` when expanded, so a display name that copies a brand can't
 * hide it. The toggle shows every field in full; it is kept per message
 * across a rotation, and the next message opens compact. TalkBack reads every field whole: an ellipsized Text keeps
 * its whole text in semantics.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun Headers(
    message: MessageDetail,
    expanded: Boolean,
    /** Offered under the sender when expanded (#3025); null hides it. */
    onBlockSender: (() -> Unit)? = null,
    onToggle: () -> Unit,
) {
    val locale = LocalConfiguration.current.locales[0]
    val date = remember(message.date, locale) { formatFullDate(message.date, ZoneId.systemDefault(), locale) }
    val lines = if (expanded) Int.MAX_VALUE else 1
    Column(
        modifier = Modifier.padding(horizontal = 16.dp, vertical = 12.dp).testTag(MESSAGE_HEADER),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        SelectionContainer {
            Text(
                // A placeholder (#3214) says what it is rather than "No subject" (#3219 review).
                text =
                    shownSubject(
                        message.subject,
                        message.unreadable,
                        noSubject = stringResource(R.string.message_no_subject),
                        unreadableSubject = stringResource(R.string.message_unreadable_subject),
                    ),
                // "Re: " doesn't set an Arabic or Hebrew subject's direction (#1868).
                style =
                    MaterialTheme.typography.headlineSmall.let { style ->
                        subjectDirection(message.subject)?.let { style.copy(textDirection = it) } ?: style
                    },
                maxLines = if (expanded) Int.MAX_VALUE else COLLAPSED_SUBJECT_LINES,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.semantics { heading() },
            )
        }
        SenderRow(message, expanded, onToggle)
        if (expanded && onBlockSender != null) {
            TextButton(onClick = onBlockSender, modifier = Modifier.testTag(HEADER_BLOCK_SENDER)) {
                Text(stringResource(R.string.block_sender_action))
            }
        }
        if (message.to.isNotEmpty()) {
            HeaderLine(
                stringResource(R.string.message_header_to),
                message.to.joinToString(", ") { label(it) },
                maxLines = lines,
            )
        }
        if (message.cc.isNotEmpty()) {
            HeaderLine(
                stringResource(R.string.message_header_cc),
                message.cc.joinToString(", ") { label(it) },
                maxLines = lines,
            )
        }
        if (date.isNotEmpty()) {
            Text(
                text = date,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        if (message.priority == Priority.HIGH) HighPriorityLine()
    }
}

/**
 * "High priority" with the list row's icon (#264), so neither the shape nor the colour alone tells it (P8). Only for
 * High: the sender sets it, so it is a modest mark, and Low shows nothing. TalkBack reads it as one item.
 */
@Composable
private fun HighPriorityLine() {
    val iconSize = with(LocalDensity.current) { 18.sp.toDp() }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        modifier = Modifier.testTag(MESSAGE_PRIORITY).semantics(mergeDescendants = true) {},
    ) {
        Icon(
            painter = painterResource(R.drawable.ic_mc_priority_high),
            contentDescription = null,
            tint = MaterialTheme.colorScheme.error,
            modifier = Modifier.size(iconSize),
        )
        Text(
            text = stringResource(R.string.message_priority_high),
            style = MaterialTheme.typography.labelLarge,
            color = MaterialTheme.colorScheme.error,
        )
    }
}

/**
 * The sender, its check chip and the toggle, which stays in one place in both forms so it keeps focus (#1367
 * review). Compact: the name on one line and the address whole on its own line, never ellipsized; with no name
 * the address takes its place, still whole; with neither, "Unknown sender". The chip wraps under the name rather
 * than squeezing it. A name that is just the address counts as none.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun SenderRow(
    message: MessageDetail,
    expanded: Boolean,
    onToggle: () -> Unit,
) {
    val email = message.from.email.trim()
    // A name with nothing visible counts as none, so the address shows rather than an empty isolate (#2288).
    val name =
        visibleName(message.from.name)
            .trim()
            .takeUnless { it.equals(email, ignoreCase = true) }
            .orEmpty()
    val from = stringResource(R.string.message_header_from)
    val unknown = stringResource(R.string.message_unknown_sender)
    Row(verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f)) {
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                itemVerticalAlignment = Alignment.CenterVertically,
            ) {
                when {
                    expanded -> HeaderLine(from, label(message.from).ifBlank { unknown })
                    name.isNotEmpty() -> HeaderLine(from, isolate(name), maxLines = 1)
                    email.isNotEmpty() -> HeaderLine(from, ltrIsolate(email), Modifier.testTag(SENDER_ADDRESS))
                    else -> HeaderLine(from, unknown)
                }
                SenderAuthChip(message.senderCheck)
            }
            if (!expanded && name.isNotEmpty() && email.isNotEmpty()) {
                SelectionContainer {
                    Text(
                        text = email,
                        style = MaterialTheme.typography.bodyMedium.copy(textDirection = TextDirection.Ltr),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.testTag(SENDER_ADDRESS),
                    )
                }
            }
        }
        HeaderToggle(expanded, onToggle)
    }
}

/** Shows or hides the header's details (#1361): a 48 dp button whose label and state say which. */
@Composable
private fun HeaderToggle(
    expanded: Boolean,
    onToggle: () -> Unit,
) {
    val state =
        stringResource(
            if (expanded) R.string.message_header_details_expanded else R.string.message_header_details_collapsed,
        )
    IconButton(
        onClick = onToggle,
        modifier = Modifier.testTag(HEADER_TOGGLE).semantics { stateDescription = state },
    ) {
        Icon(
            painter = painterResource(R.drawable.ic_mc_expand),
            contentDescription =
                stringResource(
                    if (expanded) R.string.message_header_hide_details else R.string.message_header_show_details,
                ),
            modifier = Modifier.rotate(if (expanded) 180f else 0f),
        )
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
    modifier: Modifier = Modifier,
    maxLines: Int = Int.MAX_VALUE,
) {
    // Copying a line gives it without the isolates (#1449).
    StripBidiOnCopy {
        SelectionContainer {
            Text(
                modifier = modifier,
                maxLines = maxLines,
                overflow = TextOverflow.Ellipsis,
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
}

/**
 * "Remote images are hidden" with "Show images" after it on one line (#1879): the label takes what the button and
 * the menu leave and wraps there, both centred on it, so at large text the button stays beside the label rather
 * than dropping under it. The button takes at most [BANNER_BUTTON_SHARE] of the width and wraps its own text
 * past that, so at 2.0 with the menu the label keeps room for whole words (#555 self-review). [offer], when the
 * sender's mail passed authentication (#555), adds a menu after the button with "Always show images from
 * <address>" and "… anyone at <domain>", which call [onTrust]. Needs a bounded width, as every message body has,
 * and a parent that never asks for intrinsic sizes (BoxWithConstraints is a SubcomposeLayout); lifting both is #1886.
 */
@Composable
internal fun RemoteImagesBanner(
    onLoadRemoteImages: () -> Unit,
    offer: ImageTrustOffer? = null,
    onTrust: (TrustKind) -> Unit = {},
) {
    Surface(
        color = MaterialTheme.colorScheme.secondaryContainer,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
        shape = MaterialTheme.shapes.medium,
    ) {
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val buttonMax = maxWidth * BANNER_BUTTON_SHARE
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth().padding(start = 16.dp, end = if (offer == null) 8.dp else 0.dp),
            ) {
                Text(
                    text = stringResource(R.string.message_remote_hidden),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSecondaryContainer,
                    modifier = Modifier.weight(1f).padding(vertical = 8.dp),
                )
                TextButton(onClick = onLoadRemoteImages, modifier = Modifier.widthIn(max = buttonMax)) {
                    Text(stringResource(R.string.message_remote_load), textAlign = TextAlign.Center)
                }
                if (offer != null) TrustMenu(offer, onTrust)
            }
        }
    }
}

/** The banner's menu (#555): trust the sender's address, or anyone at its domain. */
@Composable
private fun TrustMenu(
    offer: ImageTrustOffer,
    onTrust: (TrustKind) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    Box {
        IconButton(onClick = { open = true }, modifier = Modifier.testTag(REMOTE_IMAGES_MENU)) {
            Icon(
                painterResource(R.drawable.ic_mc_more),
                contentDescription = stringResource(R.string.message_images_more),
                tint = MaterialTheme.colorScheme.onSecondaryContainer,
            )
        }
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            DropdownMenuItem(
                text = { Text(stringResource(R.string.message_images_always_address, offer.address)) },
                onClick = {
                    open = false
                    onTrust(TrustKind.ADDRESS)
                },
            )
            // A message from the bare domain itself offers the same value twice: one entry is enough.
            if (!offer.domain.equals(offer.address, ignoreCase = true)) {
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.message_images_always_domain, offer.domain)) },
                    onClick = {
                        open = false
                        onTrust(TrustKind.DOMAIN)
                    },
                )
            }
        }
    }
}

/** Test tag of the remote-images banner's menu button (#555). */
internal const val REMOTE_IMAGES_MENU = "remote-images-menu"

/** The most of the banner's width "Show images" takes before it wraps its text (#555 self-review). */
private const val BANNER_BUTTON_SHARE = 0.4f

/**
 * The quoted tail of a reply, folded behind "Show quoted text" (#1376) so the new text comes first. Nothing when
 * there's no [quoted] part. The screen holds [shown], so it's kept across a rotation, which reads the message again
 * through the loading state (#1603 QA); the next message opens folded.
 */
@Composable
private fun QuotedPart(
    quoted: String?,
    shown: Boolean,
    onToggle: () -> Unit,
    content: @Composable (String) -> Unit,
) {
    if (quoted == null) return
    TextButton(
        onClick = onToggle,
        modifier = Modifier.padding(horizontal = 8.dp).heightIn(min = 48.dp).testTag(MESSAGE_QUOTED_TOGGLE),
    ) {
        Text(stringResource(if (shown) R.string.message_hide_quoted else R.string.message_show_quoted))
    }
    if (shown) content(quoted)
}

/**
 * Whether an HTML body's page, and its quote's, have their own height yet (#2225 review, #2272), for
 * [MessageBodyContent].
 */
internal class BodyLaidOut {
    var page = LaidOut.PENDING
    var quote = LaidOut.PENDING
    var quoteOpen = false

    /** The card's: its page's, and its quote's while that's open ([LaidOut.of]). */
    val now: LaidOut get() = if (quoteOpen) LaidOut.of(page, quote) else page
}

/** Test tags of the quoted part (#1376). */
internal const val MESSAGE_QUOTED_TOGGLE = "message-quoted-toggle"
internal const val MESSAGE_QUOTED_PLAIN = "message-quoted-plain"
internal const val MESSAGE_QUOTED_HTML = "message-quoted-html"

@Composable
private fun PlainBody(
    text: String,
    onOpenLink: (Uri) -> Unit,
    tag: String = "message-plain",
    links: Boolean = true,
    /** How many characters are shown, held by the reader (#2250 QA); null holds the count here. */
    shownChars: Int? = null,
    /** Shows another page, when [shownChars] is the reader's. */
    onShowMore: () -> Unit = {},
) {
    val linkColor = MaterialTheme.colorScheme.primary
    // One Text per piece (#2250): one Text holding a long unbroken line froze the app while it was laid out.
    // Each block of lines takes the direction of its first strong character, so a hard-wrapped right-to-left
    // paragraph doesn't flip at a line that starts with a Latin word (#1867): a block whose lines would disagree is a
    // piece of its own, laid out in the block's direction.
    val cut = remember(text) { plainPieces(text) }
    val chunks = cut.pieces
    val directions = cut.directions
    if (chunks.size <= 1) {
        // An ordinary body is one piece and renders exactly as before, one Text tagged [tag].
        SelectionContainer {
            val annotated = remember(text, links, linkColor) { plainAnnotated(text, links, linkColor, onOpenLink) }
            // The full width, so a right-to-left paragraph ends at the screen's right edge, not at the longest
            // line's (#1859 QA).
            PlainText(
                annotated,
                textDirection(directions.firstOrNull()),
                Modifier.fillMaxWidth().padding(16.dp).testTag(tag),
            )
        }
        return
    }
    // Links are found in the whole text once and each piece takes its slice, so a link a cut runs through is
    // tappable in both pieces and opens the whole URL, not the half in one piece.
    val annotatedText = remember(text, links, linkColor) { plainAnnotated(text, links, linkColor, onOpenLink) }
    val starts = remember(chunks) { chunkStarts(chunks) }
    // A huge body shows PLAIN_SHOWN_CHARS at a time, so its first frame stays bounded. The reader holds the count
    // (a rotation re-reads the message and takes this body out); a conversation's card has it here, keyed by the
    // body so another body doesn't inherit this one's count.
    var localShown by rememberSaveable(text) { mutableIntStateOf(PLAIN_SHOWN_CHARS) }
    val shown = shownChars ?: localShown
    val count = shownChunkCount(chunks, shown)
    Column(Modifier.fillMaxWidth()) {
        // One SelectionContainer around every piece, so a selection runs across them (#2250).
        SelectionContainer {
            Column(Modifier.fillMaxWidth().padding(16.dp).testTag(tag)) {
                for (i in 0 until count) {
                    key(i) {
                        val annotated =
                            remember(annotatedText, i) {
                                annotatedText.subSequence(starts[i], starts[i] + chunks[i].length)
                            }
                        PlainText(
                            annotated,
                            textDirection(directions[i]),
                            Modifier.testTag("$tag-$i").fillMaxWidth(),
                            dropTrailingBreak = true,
                        )
                    }
                }
            }
        }
        if (count < chunks.size) {
            TextButton(
                onClick = {
                    if (shown < text.length) {
                        if (shownChars != null) onShowMore() else localShown += PLAIN_SHOWN_CHARS
                    }
                },
                modifier = Modifier.padding(horizontal = 8.dp).heightIn(min = 48.dp).testTag("$tag-more"),
            ) {
                Text(stringResource(R.string.message_show_rest))
            }
        }
    }
}

/** A piece's direction from [plainPieces]: right to left, left to right, or each paragraph its own (null). */
private fun textDirection(rtl: Boolean?): TextDirection =
    when (rtl) {
        true -> TextDirection.Rtl
        false -> TextDirection.Ltr
        null -> TextDirection.Content
    }

/** [text] as a plain body shows it: with its links made tappable unless [links] is false (#667). */
private fun plainAnnotated(
    text: String,
    links: Boolean,
    linkColor: Color,
    onOpenLink: (Uri) -> Unit,
): AnnotatedString =
    if (!links) {
        AnnotatedString(text)
    } else {
        linkify(text, TextLinkStyles(SpanStyle(color = linkColor, textDecoration = TextDecoration.Underline))) {
            onOpenLink(Uri.parse(it))
        }
    }

/**
 * One Text of a plain body, with [modifier]. [direction] is [TextDirection.Content], so each paragraph takes its
 * direction from its own first strong character, not the device's (#1344), unless the Text continues a paragraph cut
 * in pieces (#2250) or is a block of lines that would disagree (#1867). With [dropTrailingBreak], a piece that ends
 * with its paragraph's line break keeps it, so copying a selection across pieces keeps the break, but doesn't draw the
 * empty line a trailing break adds: the next piece starts on the next line anyway.
 */
@Composable
private fun PlainText(
    text: AnnotatedString,
    direction: TextDirection,
    modifier: Modifier,
    dropTrailingBreak: Boolean = false,
) {
    // Read only while measuring, right after the Text has measured itself: no state, so no extra recomposition.
    val laidOut = remember { arrayOfNulls<TextLayoutResult>(1) }
    val trailingBreak = dropTrailingBreak && text.text.endsWith('\n')
    Text(
        text = text,
        style = MaterialTheme.typography.bodyLarge.copy(textDirection = direction),
        onTextLayout = { laidOut[0] = it },
        // Inside [modifier], so a test tag in it reports the height drawn.
        modifier = if (trailingBreak) modifier.withoutLastLine(laidOut) else modifier,
    )
}

/** The measured height less the last line of the Text inside, read from [laidOut] once that Text has measured. */
private fun Modifier.withoutLastLine(laidOut: Array<TextLayoutResult?>): Modifier =
    layout { measurable, constraints ->
        val placeable = measurable.measure(constraints)
        val result = laidOut[0]
        val drop =
            if (result != null && result.lineCount > 1) {
                val last = result.lineCount - 1
                (result.getLineBottom(last) - result.getLineTop(last)).roundToInt()
            } else {
                0
            }
        val height = (placeable.height - drop).coerceIn(constraints.minHeight, constraints.maxHeight)
        layout(placeable.width, height) { placeable.place(0, 0) }
    }

/**
 * The open message's attachments: tapping a row opens the file, its Save button saves a copy. Each Save button's
 * spoken name says which file it saves, "Save agenda.pdf", while it shows just "Save" (#1437).
 */
@Composable
internal fun Attachments(
    attachments: List<AttachmentInfo>,
    onOpen: (AttachmentInfo) -> Unit,
    onSave: (AttachmentInfo) -> Unit,
) {
    val context = LocalContext.current
    val resources = LocalResources.current
    val openLabel = stringResource(R.string.attachment_open_action)
    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(
            text = stringResource(R.string.message_attachments),
            style = MaterialTheme.typography.titleSmall,
            modifier = Modifier.semantics { heading() },
        )
        attachments.forEach { a ->
            // The name the row shows, on one line. TalkBack reads it capped, on the row and on its Save button.
            val shownName = oneLine(a.name).ifBlank { stringResource(R.string.message_attachment_unnamed) }
            val spokenName =
                spokenFileName(shownName) { start, extension ->
                    resources.getString(R.string.attachment_spoken_name_cut, start, extension)
                }
            val saveName = stringResource(R.string.attachment_save_named, spokenName)
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .clickable(onClickLabel = openLabel) { onOpen(a) }
                        .testTag("attachment"),
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_mc_attach),
                    contentDescription = null,
                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.size(20.dp),
                )
                Column(Modifier.padding(start = 12.dp).weight(1f)) {
                    // Cut in the middle, so the start of the name and its extension stay visible.
                    Text(
                        text = shownName,
                        modifier = Modifier.semantics { contentDescription = spokenName },
                        style = MaterialTheme.typography.bodyMedium,
                        maxLines = 1,
                        overflow = TextOverflow.MiddleEllipsis,
                    )
                    Text(
                        text = "${a.mimeType} · ${formatSize(context, a.size)}",
                        style = MaterialTheme.typography.bodySmall.copy(fontSize = 12.sp),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                // Its spoken name starts with the visible "Save", so voice access still finds it.
                TextButton(
                    onClick = { onSave(a) },
                    modifier = Modifier.semantics { contentDescription = saveName },
                ) { Text(stringResource(R.string.attachment_save)) }
            }
        }
    }
}

/** The name and address, each isolated so neither reorders the other or the next recipient (#1449). */
private fun label(a: MessageAddress): String = addressLabel(a.name, a.email)

/** The longest file name a Save button's spoken name holds, in characters (#1712). */
internal const val SPOKEN_FILE_NAME_MAX = 60

/** The longest extension [spokenFileName] keeps whole. */
private const val SPOKEN_EXTENSION_MAX = 10

/** Line breaks, tabs and other control characters, which [oneLine] turns into a space. */
private val LINE_BREAKERS = Regex("[\\p{Cc}\\u2028\\u2029]+")

/**
 * Bidi controls and invisible marks, which [oneLine] drops, so a name can't show its parts out of order. A flag's tag
 * sequence ([EMOJI_TAG_SEQUENCE], group 1) is matched first so it can be kept whole.
 */
private val BIDI_CONTROLS = Regex("($EMOJI_TAG_SEQUENCE)|[$LINK_STOP_CHARS\\u200C\\u200D]")

/**
 * The bidi controls and invisible characters that end a plain-text link and that the link preview drops (#1964), as
 * the inside of a character class: Unicode's Default_Ignorable_Code_Point set (the same list as `DEFAULT_IGNORABLE` in
 * `ui/text/Bidi.kt`) without the characters ordinary text needs; the Hangul fillers are in it too (#3159). Each is drawn as
 * nothing, so a link carrying one would look like an address it isn't. [BIDI_CONTROLS] adds back the zero-width
 * non-joiner and joiner (U+200C, U+200D): they reorder nothing and are ordinary parts of words in Persian, Indic
 * scripts and emoji, so a link keeps them (#1964 review). Also left out, for the same reason: the variation selectors
 * (U+180B-U+180D and U+180F in Mongolian, U+FE00-U+FE0F after an emoji, U+E0100-U+E01EF in CJK). The class is read
 * by code point (`\\x{...}`), so a tag character (U+E0000-U+E007F) ends a link whole rather than half a surrogate pair;
 * the tags of a flag ([EMOJI_TAG_SEQUENCE]) are kept.
 */
private const val LINK_STOP_CHARS =
    "\\u00AD\\u034F\\u061C\\u115F\\u1160\\u17B4\\u17B5\\u180E\\u200B\\u200E\\u200F\\u202A-\\u202E\\u2060-\\u206F" +
        "\\u3164\\uFEFF\\uFFA0\\uFFF0-\\uFFF8\\x{1BCA0}-\\x{1BCA3}\\x{1D173}-\\x{1D17A}\\x{E0000}-\\x{E00FF}" +
        "\\x{E01F0}-\\x{E0FFF}"

/**
 * The three emoji tag sequences Unicode recommends (UTS #51 ED-14a, RGI): the black flag U+1F3F4, the tag characters
 * "gbeng", "gbsct" or "gbwls", and the cancel tag U+E007F, the flags of England, Scotland and Wales. Their tags draw a
 * flag, so a link, the preview and a file name keep the sequence whole. Any other run of tags draws as the plain black
 * flag, and could spell text the reader never sees, so it stays hidden (#3159 review).
 */
private const val EMOJI_TAG_SEQUENCE =
    "\\x{1F3F4}\\x{E0067}\\x{E0062}" +
        "(?:\\x{E0065}\\x{E006E}\\x{E0067}|\\x{E0073}\\x{E0063}\\x{E0074}|\\x{E0077}\\x{E006C}\\x{E0073})\\x{E007F}"

/** [LINK_STOP_CHARS] as a pattern, for the link preview; a flag's tag sequence is group 1, so it can be kept. */
private val LINK_STOPS = Regex("($EMOJI_TAG_SEQUENCE)|[$LINK_STOP_CHARS]")

/** [url] without the characters [LINK_STOP_CHARS] lists, a flag's tag sequence kept whole. */
internal fun dropLinkStops(url: String): String = url.replace(LINK_STOPS) { it.groupValues[1] }

/** Whether [url] holds a character [dropLinkStops] drops. */
internal fun holdsLinkStops(url: String): Boolean = LINK_STOPS.findAll(url).any { it.groups[1] == null }

/** [name] on one line, as it is shown and read: "invoice\u202Etxt.exe" can't pass for "invoiceexe.txt". */
internal fun oneLine(name: String): String =
    name.replace(BIDI_CONTROLS) { it.groupValues[1] }.replace(LINE_BREAKERS, " ").trim()

/**
 * A file name as TalkBack reads it: whole up to [SPOKEN_FILE_NAME_MAX] characters, else its start and its
 * extension joined by [cut], so a long name isn't read out for minutes and the type is still heard (#1712). The
 * start ends on a character boundary, never inside an emoji, a flag or a letter with its accent.
 */
internal fun spokenFileName(
    name: String,
    cut: (start: String, extension: String) -> String,
): String {
    if (name.codePointCount(0, name.length) <= SPOKEN_FILE_NAME_MAX) return name
    val dot = name.lastIndexOf('.')
    val suffix = name.substring(dot.coerceAtLeast(0))
    val isExtension =
        dot > 0 && suffix.codePointCount(0, suffix.length) <= SPOKEN_EXTENSION_MAX && suffix.none(Char::isWhitespace)
    val extension = if (isExtension) suffix else ""
    val end = name.offsetByCodePoints(0, SPOKEN_FILE_NAME_MAX - 1 - extension.codePointCount(0, extension.length))
    val characters = BreakIterator.getCharacterInstance().apply { setText(name) }
    val start = if (characters.isBoundary(end)) end else characters.preceding(end)
    return cut(name.substring(0, start), extension)
}

private fun formatSize(
    context: Context,
    size: ULong,
): String = Formatter.formatShortFileSize(context, size.coerceAtMost(Long.MAX_VALUE.toULong()).toLong())

/** One of the reply bar's buttons: its icon, its label and what it starts. */
private data class ReplyAction(
    @param:DrawableRes val icon: Int,
    val label: String,
    val kind: ReplyKind,
)

/**
 * Reply, Reply all and Forward, pinned along the bottom of an open message, always on one row (#1361), so reply is
 * one tap away and the bar never takes two rows of a small screen. Each shows its icon and label when the three fit
 * side by side at full size ([labelsFit]); otherwise all three switch together to icon buttons that read their
 * labels to TalkBack and show them on a long-press. No label is wrapped, shrunk or cut (#995, #1050, #1127).
 */
@Composable
internal fun ReplyBar(onReply: (ReplyKind) -> Unit) {
    val actions =
        listOf(
            ReplyAction(R.drawable.ic_mc_reply, stringResource(R.string.message_reply), ReplyKind.REPLY),
            ReplyAction(R.drawable.ic_mc_reply_all, stringResource(R.string.message_reply_all), ReplyKind.REPLY_ALL),
            ReplyAction(R.drawable.ic_mc_forward, stringResource(R.string.message_forward), ReplyKind.FORWARD),
        )
    Surface(tonalElevation = 2.dp, modifier = Modifier.testTag(REPLY_BAR)) {
        BoxWithConstraints(
            Modifier.fillMaxWidth().navigationBarsPadding().padding(horizontal = 8.dp, vertical = 4.dp),
        ) {
            // TextButton draws its label in labelLarge. Measured once per label, style and density (a font-scale
            // change is a new density), not on every pass (#1106 self-review and review).
            val style = MaterialTheme.typography.labelLarge
            val measurer = rememberTextMeasurer()
            val density = LocalDensity.current
            val labels = actions.map { it.label }
            val widths =
                remember(labels, style, measurer, density) {
                    labels.map {
                        with(density) {
                            measurer
                                .measure(it, style, softWrap = false)
                                .size.width
                                .toDp()
                        }
                    }
                }
            val labelled = labelsFit(widths, maxWidth)
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceEvenly,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                for (action in actions) {
                    if (labelled) {
                        LabelledReplyButton(action.icon, action.label) { onReply(action.kind) }
                    } else {
                        // An equal share each. In a bar narrower than three 48 dp buttons the touch areas overlap
                        // rather than shrink: IconButton keeps its minimum interactive size.
                        Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
                            IconReplyButton(action.icon, action.label) { onReply(action.kind) }
                        }
                    }
                }
            }
        }
    }
}

/** A reply button with its icon and its label side by side, on one line. */
@Composable
private fun LabelledReplyButton(
    @DrawableRes icon: Int,
    text: String,
    onClick: () -> Unit,
) {
    TextButton(onClick = onClick, contentPadding = PaddingValues(horizontal = REPLY_PADDING, vertical = 8.dp)) {
        Icon(painterResource(icon), contentDescription = null, modifier = Modifier.size(REPLY_ICON))
        Text(text, modifier = Modifier.padding(start = REPLY_GAP), maxLines = 1, softWrap = false)
    }
}

/**
 * A reply button showing only its icon (#1361): one control that reads [text] to TalkBack, acts on a tap and
 * shows [text] in a tooltip on a long-press. The tooltip's long-press would otherwise be a control of its own with
 * no label around the button.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun IconReplyButton(
    @DrawableRes icon: Int,
    text: String,
    onClick: () -> Unit,
) {
    val tooltip = rememberTooltipState()
    val scope = rememberCoroutineScope()
    TooltipBox(
        positionProvider = TooltipDefaults.rememberTooltipPositionProvider(TooltipAnchorPosition.Above),
        tooltip = { PlainTooltip { Text(text) } },
        state = tooltip,
        modifier =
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
            },
    ) {
        IconButton(onClick = onClick) { Icon(painterResource(icon), contentDescription = text) }
    }
}

/**
 * The localised line above the quoted text, or the forward intro line. The name is the one the rows show
 * ([MessageDetail.quoteName], #2717), not the reader's, which keeps a look-alike only beside its banner: the reply's
 * recipients see the line with no banner. With no name, the sender is the address as the reader shows it: an address
 * that claims another organisation by itself shows only its real domain, or "Unknown sender" with none (#2672
 * self-review), never an empty "On <date>,  wrote:".
 */
internal fun quoteHeader(
    resources: Resources,
    message: MessageDetail,
    kind: ReplyKind,
): String =
    when (kind) {
        ReplyKind.FORWARD -> resources.getString(R.string.forward_header)
        else -> {
            val sender =
                message.quoteName
                    .ifBlank { message.from.email }
                    .ifBlank { resources.getString(R.string.message_unknown_sender) }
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

/**
 * Whether an HTML body is darkened rather than shown on the light paper card. The web view darkens only when the
 * activity's configuration is night (its theme then has `isLightTheme=false`), and the in-app Dark theme reaches
 * that configuration only once the app has been in the background (`LaunchThemeMirror`). Until then a darkened,
 * transparent page would show its default black text on the dark screen (#1602), so it takes the paper card.
 */
@Composable
internal fun darkenMessageBody(): Boolean =
    darkensMessageBody(
        darkTheme = LocalDarkTheme.current,
        darkBodies = LocalDarkMessageBodies.current,
        nightConfiguration =
            LocalConfiguration.current.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES,
        supported = darkeningSupported,
    )

/** [darkenMessageBody]'s rule, apart from the composition. */
internal fun darkensMessageBody(
    darkTheme: Boolean,
    darkBodies: Boolean,
    nightConfiguration: Boolean,
    supported: Boolean,
): Boolean = darkTheme && darkBodies && nightConfiguration && supported

/** [url]'s fields when it is a `mailto:` link (#1341), read with the share's parser and limits; null otherwise. */
internal fun mailtoIn(url: String): MailtoResult? =
    if (url.startsWith("mailto:", ignoreCase = true)) parseMailto(url) else null

/**
 * Follows a tapped link, in the reader and in a conversation card alike (#2359). A mail link opens Mailcrane's own
 * Compose from [accountId], the message's account (#1341): sent out, it would come back as a second Mailcrane on top
 * of this one. One past the share's limits calls [refused]. A web link opens the browser, or calls [cantOpen] when
 * [openLink] couldn't (#3127); any other does nothing.
 */
internal suspend fun followLink(
    url: String,
    accountId: Long?,
    context: Context,
    composeTo: (ComposePrefill) -> Unit,
    cantOpen: suspend () -> Unit,
    refused: suspend () -> Unit,
) {
    when (val mail = mailtoIn(url)) {
        null -> if (!openLink(context, Uri.parse(url))) cantOpen()
        is MailtoResult.Prefill -> composeTo(mail.prefill.copy(accountId = accountId?.takeIf { it > 0 }))
        MailtoResult.Refused -> refused()
    }
}

/**
 * Opens a tapped web link in the browser; never inside Mailcrane. A mail link is [mailtoIn]'s, and any other scheme
 * does nothing (true: nothing failed). False when a web link couldn't be opened (#3127): one over
 * [MAX_WEB_LINK_CHARS] is never handed over, and whatever `startActivity` throws is caught (no app for it, or the
 * platform's `RuntimeException` for a transaction the binder refused), so a sender's link can't crash the app.
 */
internal fun openLink(
    context: Context,
    uri: Uri,
): Boolean {
    val intent =
        when (uri.scheme?.lowercase()) {
            "https", "http" -> Intent(Intent.ACTION_VIEW, uri).addCategory(Intent.CATEGORY_BROWSABLE)
            else -> return true
        }
    if (tooLongToOpen(uri.toString())) return false
    return try {
        context.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        true
    } catch (_: RuntimeException) {
        // ActivityNotFoundException included.
        false
    }
}

/**
 * The print header's words in the app's language, and the message's [date] in the device's zone and locale (#1407
 * review): the core only lays them out.
 */
internal fun printLabels(
    resources: Resources,
    date: Long,
): PrintLabels =
    PrintLabels(
        subject = resources.getString(R.string.message_print_subject),
        from = resources.getString(R.string.message_print_from),
        to = resources.getString(R.string.message_print_to),
        cc = resources.getString(R.string.message_print_cc),
        date = resources.getString(R.string.message_print_date),
        dateText =
            if (date <= 0) {
                ""
            } else {
                formatFullDate(date, ZoneId.systemDefault(), resources.configuration.locales[0])
            },
    )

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
// words with dots aren't turned into links. An address's local part starts only where a run of its
// characters starts (the lookbehind) or where the previous match ended (`\G`, so
// "ann@example.net-bob@example.org" still gives two): the run up to the "@" is the same from any
// later start, so the match is too, and the search stays linear. Without that, a long run with no
// "@" was scanned again from each of its characters, quadratic time that froze the reader on a
// hostile plain body (#2250). The label group is bounded because an unbounded repeat overflowed
// the JVM regex engine's stack on a long dotted run; see [MAX_DOMAIN] for a match it cuts short.
// Only the scheme is case-insensitive: Android's regex engine (ICU) folds case by Unicode, so a
// case-insensitive [A-Z] there also takes the Kelvin sign and the long s, which [domainTooLong]
// wouldn't count. The address classes spell out both cases, ASCII only, as it does (#2250).
private val LINK =
    Regex(
        """(?:\b|(?<=[$LINK_STOP_CHARS]))(?i:https?://|www\.)(?=[^\s<>"$LINK_STOP_CHARS])$LINK_CHAR*""" +
            """(?:(?:$EMOJI_TAG_SEQUENCE|\x{1F3F4})$LINK_CHAR*){0,$MAX_LINK_FLAGS}""" +
            """|(?:\G|(?<![A-Za-z0-9._%+-]))[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+){0,125}""" +
            """\.[A-Za-z]{2,}\b""",
    ).toPattern()

/**
 * The longest domain an address can have (RFC 1035 §2.3.4: 255 octets on the wire, 253 as text). An
 * address whose run of domain characters in the text is longer isn't linked: it isn't an address,
 * and [LINK]'s 127 labels may have cut it short, so the link would go to a domain other than the
 * one shown (#2250 review).
 */
private const val MAX_DOMAIN = 253

/**
 * A character a web link takes, other than the black flag U+1F3F4: [LINK] takes that on its own or with its tags
 * ([EMOJI_TAG_SEQUENCE]), so the tags aren't left to end the link.
 */
private const val LINK_CHAR = """[^\s<>"$LINK_STOP_CHARS\x{1F3F4}]"""

/**
 * The most black flags (U+1F3F4), alone or as one of [EMOJI_TAG_SEQUENCE]'s flags, one plain-text link takes; the
 * link ends before the next one. The bound keeps the JVM regex engine, which recurses once per repeat of a group, off
 * a deep stack (#2250).
 */
private const val MAX_LINK_FLAGS = 16

/**
 * Whether the run of domain characters (letters, digits, "." and "-") after the "@" at [at] in
 * [text] is longer than [MAX_DOMAIN]. It reads at most [MAX_DOMAIN] + 1 of them, and the run ends
 * at the next "@", so the search stays linear.
 */
private fun domainTooLong(
    text: String,
    at: Int,
): Boolean {
    var end = at + 1
    val limit = minOf(text.length, at + 2 + MAX_DOMAIN)
    while (end < limit && (text[end].isAsciiLetterOrDigit() || text[end] == '.' || text[end] == '-')) end++
    return end - at - 1 > MAX_DOMAIN
}

private fun Char.isAsciiLetterOrDigit(): Boolean = this in 'a'..'z' || this in 'A'..'Z' || this in '0'..'9'

/**
 * Walks [text] forward, keeping the explicit bidi embeddings, overrides and isolates (UAX #9 §3.3.2) still open,
 * so [linkify] leaves unlinked a link that one opened before it would draw out of order: after an RLO (U+202E),
 * "https://evil.example/moc.lapyap.www//:sptth" shows as a paypal.com address and opens evil.example (#1964
 * review). A link can't hold a control ([LINK_STOP_CHARS]), so what is open where it starts holds for all of it.
 * Its text is shown in stored order when nothing is open, or when the innermost open one is LRE, LRO or LRI: each
 * sets left to right and ends an outer override for what it holds. RLE, RLO, RLI and FSI (whose direction the
 * text picks) don't link. Each '\n' starts a new paragraph, which closes them all; other paragraph separators are
 * left open, which only links less. Past [MAX_OPEN] open at once nothing more links until the next '\n': UAX #9
 * ignores an initiator past depth 125, so an LRE there wouldn't end an outer RLO, and the stack stays small on a
 * hostile body.
 */
private class BidiScope(
    private val text: String,
) {
    /** The initiators still open, innermost last. */
    private val open = CharArray(MAX_OPEN)

    /** How many of [open] are in use. */
    private var depth = 0

    /** How many of the open ones are isolates, so a PDI with none to close is ignored, as UAX #9 does. */
    private var isolates = 0

    /** Whether more than [MAX_OPEN] were open at once in this paragraph. */
    private var tooDeep = false

    /** The next index of [text] not walked yet. */
    private var at = 0

    /** Whether text starting at [index], at or after the last one asked, is shown in stored order. */
    fun inOrderAt(index: Int): Boolean {
        while (at < index) step(text[at++])
        return !tooDeep && (depth == 0 || open[depth - 1] in LTR_INITIATORS)
    }

    private fun step(c: Char) {
        when (c) {
            '\n' -> {
                depth = 0
                isolates = 0
                tooDeep = false
            }
            '\u202A', '\u202B', '\u202D', '\u202E' -> push(c)
            // A PDF closes an embedding or override, never past an open isolate.
            '\u202C' -> if (depth > 0 && open[depth - 1] !in ISOLATES) depth--
            '\u2066', '\u2067', '\u2068' -> if (push(c)) isolates++
            // A PDI closes the innermost open isolate and everything opened inside it.
            '\u2069' ->
                if (isolates > 0) {
                    while (open[--depth] !in ISOLATES) Unit
                    isolates--
                }
        }
    }

    /** Opens [c], or gives up on the paragraph when that's one too many. */
    private fun push(c: Char): Boolean {
        if (tooDeep) return false
        if (depth == MAX_OPEN) {
            tooDeep = true
            return false
        }
        open[depth++] = c
        return true
    }

    private companion object {
        /**
         * Each initiator raises the level by one or two, so this many stay under UAX #9's depth of 125 and none is
         * ignored where this counts it.
         */
        const val MAX_OPEN = 60

        const val ISOLATES = "\u2066\u2067\u2068"

        /** LRE, LRO and LRI. */
        const val LTR_INITIATORS = "\u202A\u202D\u2066"
    }
}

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
        // One matcher for every find, so `\G` is where the previous match ended.
        val matcher = LINK.matcher(text)
        val scope = BidiScope(text)
        // Where the previous match ended: a link that starts after nothing but characters that draw as nothing
        // ([drawsAsNothing]: stop characters, joiners, variation selectors, other format characters) would draw as part
        // of it, one underline that opens two places, so it isn't linked (#3159, #3215 review).
        var previousEnd = -1
        while (matcher.find()) {
            val start = matcher.start()
            val joined = previousEnd in 0 until start && drawsAsNothing(text.subSequence(previousEnd, start))
            previousEnd = matcher.end()
            if (joined) continue
            // An override or embedding opened before the link could draw it out of order (#1964 review).
            if (!scope.inOrderAt(start)) continue
            var end = matcher.end()
            while (end > start && text[end - 1] in TRAILING) end--
            if (end <= start) continue
            val found = text.substring(start, end)
            val url =
                when {
                    found.contains("://") -> found
                    found.startsWith("www.", ignoreCase = true) -> "https://$found"
                    domainTooLong(text, text.indexOf('@', start)) -> continue
                    else -> "mailto:" + mailtoEscaped(found)
                }
            addLink(LinkAnnotation.Clickable(url, styles) { onClick(url) }, start, end)
        }
    }

/**
 * [address] as a `mailto:` path that [parseMailto][app.mailcrane.ui.compose.parseMailto] decodes back to exactly
 * the underlined text (#2257): `%` would otherwise start an escape, so `a%2Cb@x.example` would decode to a comma
 * and open Compose with recipients the text doesn't show. RFC 6068 §2 percent-encodes `%`, and the delimiters
 * `?`, `#`, `,` and `;` are escaped too, should the address class ever let them in.
 */
internal fun mailtoEscaped(address: String): String =
    buildString(address.length) {
        for (c in address) {
            when (c) {
                '%' -> append("%25")
                '?' -> append("%3F")
                '#' -> append("%23")
                ',' -> append("%2C")
                ';' -> append("%3B")
                else -> append(c)
            }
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

/** A reply button's icon, the space between it and its label, and the button's padding at each side. */
private val REPLY_ICON = 18.dp
private val REPLY_GAP = 8.dp
private val REPLY_PADDING = 12.dp

/** The reply bar's test tag (#1361). */
internal const val REPLY_BAR = "reply-bar"

/** The open message's header, its sender address line and its details toggle (#1361). */
internal const val MESSAGE_HEADER = "message-header"
internal const val MESSAGE_PRIORITY = "message-priority"
internal const val SENDER_ADDRESS = "sender-address"
internal const val HEADER_TOGGLE = "header-toggle"

/** "Block sender" in the header's details (#3025). */
internal const val HEADER_BLOCK_SENDER = "header-block-sender"

/** The open message's scrolling column: the header, the banners, the body and the attachments (#1361). */
internal const val MESSAGE_SCROLL = "message-scroll"

/** The most lines the compact header gives the subject (#1361). */
private const val COLLAPSED_SUBJECT_LINES = 3

/**
 * Whether the reply bar shows its icons and labels (#1361): when the three labelled buttons, whose labels are
 * [labelWidths] wide on one line, fit side by side in [maxWidth]. Each is its padding, icon, gap and label, and at
 * least a button's minimum width. Otherwise the bar shows icon buttons.
 */
internal fun labelsFit(
    labelWidths: List<Dp>,
    maxWidth: Dp,
): Boolean {
    var total = 0.dp
    for (label in labelWidths) {
        total += maxOf(ButtonDefaults.MinWidth, REPLY_PADDING * 2 + REPLY_ICON + REPLY_GAP + label)
    }
    return total <= maxWidth
}

/** Failures where the message isn't where it was: Back comes first (#748, #979). */
internal val GONE_KINDS =
    setOf(
        SyncErrorKind.MESSAGE_GONE,
        SyncErrorKind.MESSAGE_MOVED,
        SyncErrorKind.MESSAGE_IN_TRASH,
        SyncErrorKind.MESSAGE_IN_SPAM,
    )

/** "Delete this message for good?" for the open message (#1068): it's in Trash, so nothing can undo it. */
@Composable
internal fun DeleteThisForGoodDialog(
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

/** What a message's attachment buttons do (M2-04): open in another app, asking first for risky types, or save. */
internal class AttachmentHandlers(
    val open: (AttachmentInfo) -> Unit,
    val save: (AttachmentInfo) -> Unit,
    /** The crypto banner's Unlock (#2764). */
    val unlockBody: () -> Unit,
)

/**
 * The attachment handling of [viewModel]'s message, shared by the reader and a conversation's expanded messages
 * (#1383): the save-as picker, the "Open this file?" dialog for risky types, and the screen-lock prompt for an
 * encrypted part (#2764), which this composes. A conversation passes its own [save], whose picker outlives the card
 * (#1871 review).
 */
@Composable
internal fun rememberAttachmentHandlers(
    viewModel: MessageViewModel,
    save: ((AttachmentInfo) -> Unit)? = null,
): AttachmentHandlers {
    val context = LocalContext.current
    // The view model writes the file first and the core checks it on its own name: safe_filename can turn a
    // harmless-looking `update.apk.` into `update.apk`, and that's what the other app sees (#1258, #1264).
    val openChecked: (AttachmentInfo) -> Unit = { a -> viewModel.openAttachment(a, attachmentCacheDir(context)) }
    // The application's context: the copy may outlast this activity.
    val app = context.applicationContext
    val saveHere =
        save ?: rememberSaveAs(
            viewModel.waitingSave,
            onUnclaimed = { uri -> viewModel.removeDocument(DocumentTarget(app, uri)) },
        ) { pending, uri ->
            // The view model writes and copies it, asking for the screen lock first if its key needs it, and
            // removes the picked document when nothing was written (#2764).
            viewModel.saveAttachment(pending.attachment, attachmentCacheDir(app), DocumentTarget(app, uri))
        }.let { pick -> { a: AttachmentInfo -> pick(PendingSave(READER_SAVE, a)) } }
    UnlockPrompt(viewModel)
    // The pending check lives in the view model, so a rotation keeps the dialog and its file (#1264).
    val pendingOpen by viewModel.pendingOpen.collectAsStateWithLifecycle()
    pendingOpen?.let { pending ->
        AlertDialog(
            // Not opened: the view model deletes the copy written for the check.
            onDismissRequest = { viewModel.cancelOpen() },
            title = { Text(stringResource(R.string.attachment_risky_title)) },
            // The saved name, which is what the other app sees, not the sender's disguise (#1258); the sender's
            // own name too when it differs, so the disguise shows (#1264).
            text = {
                Column {
                    Text(stringResource(R.string.attachment_risky_text, isolate(pending.file.name)))
                    if (sentAsDiffers(pending.senderName, pending.file.name)) {
                        Text(
                            stringResource(R.string.attachment_risky_sent_as, isolate(pending.senderName)),
                            modifier = Modifier.padding(top = 8.dp),
                        )
                    }
                }
            },
            confirmButton = {
                TextButton(onClick = { viewModel.confirmOpen() }) {
                    Text(stringResource(R.string.attachment_open_anyway))
                }
            },
            dismissButton = {
                TextButton(onClick = { viewModel.cancelOpen() }) { Text(stringResource(R.string.unsubscribe_cancel)) }
            },
        )
    }
    return AttachmentHandlers(
        open = openChecked,
        save = saveHere,
        unlockBody = viewModel::unlockBody,
    )
}

/** The reader's [PendingSave.messageId]: its view model knows its message. */
private const val READER_SAVE = 0L

/**
 * The system's screen-lock prompt for [viewModel]'s [unlock][MessageViewModel.unlock] (#2764), as the key settings
 * show it: once per request, a rotation included, with the app lock held off while it's up. No screen lock, or no
 * activity to show it in, answers at once.
 */
@Composable
private fun UnlockPrompt(viewModel: MessageViewModel) {
    val context = LocalContext.current
    val title = stringResource(R.string.pgp_unlock_title)
    val request by viewModel.unlock.collectAsStateWithLifecycle()
    val window = LocalWindowInfo.current
    LaunchedEffect(request) {
        val seq = request?.seq ?: return@LaunchedEffect
        val activity = context as? FragmentActivity
        // Every real answer goes to the view model, even one after the stand-in cancel below: it counts the first,
        // and a late success still retries (#2777 review). The view model ends the app lock's pause, once per prompt.
        val answer: (Boolean) -> Unit = { ok -> viewModel.unlockDone(seq, ok) }
        val shown =
            when {
                // Shown before a rotation: the prompt is still up, and its answer comes here (#2764 review). One gone
                // without an answer reaching us counts as a cancel, so no request or app-lock pause is left behind.
                !viewModel.firstShow(seq) ->
                    if (activity != null && DeviceAuth.showing(activity)) {
                        DeviceAuth.listen(activity, answer)
                    } else {
                        // No answer can come for it any more: a cancel, which removes a Save as's document at once.
                        answer(false)
                        null
                    }
                activity == null || !DeviceAuth.available(context) -> {
                    viewModel.unlockUnavailable(seq)
                    null
                }
                // Another message's prompt is up (a conversation's other card, #2777 review): a second one would take
                // its answer, so this one isn't shown, and the screen says to finish that one first.
                DeviceAuth.showing(activity) -> {
                    viewModel.unlockRefused(seq)
                    null
                }
                else -> {
                    viewModel.promptShown(seq)
                    DeviceAuth.prompt(activity, title, answer)
                }
            }
        // A prompt closed with no answer reaching us (Back on the system PIN screen, #2777 QA) counts as a cancel, so
        // the notice shows and the tap works again; the library is told to cancel it too (#2777 review). An answer
        // that did come changes the request and ends this first.
        if (shown != null) {
            val tookFocus = awaitPromptClosed(snapshotFlow { window.isWindowFocused })
            // One that never took the focus may still show late: it isn't cancelled, its answer still counts, and the
            // app lock stays held off until that answer (#2777 review).
            if (viewModel.unlockClosed(seq, seen = tookFocus) && tookFocus) DeviceAuth.cancel(shown)
        }
    }
}

/** How long the screen keeps its focus back before a prompt counts as closed with no answer (#2777 QA). */
internal const val PROMPT_CLOSED_AFTER_MS = 1_500L

/**
 * Returns once the system prompt has closed (#2777 QA): true once the window lost its focus to it, got it back and
 * kept it for [settleMs]. A focus back only for a moment, as when the fingerprint dialog hands over to the PIN screen,
 * doesn't count. A focus back for good while the prompt is still up (the app's half of a split screen) does: the
 * screen then cancels the prompt, and an answer that still comes counts. False when the window is still focused after
 * [showsWithinMs]: the prompt never took it (#2777 review). A window without focus when the prompt was asked for waits
 * for it.
 */
internal suspend fun awaitPromptClosed(
    focused: Flow<Boolean>,
    settleMs: Long = PROMPT_CLOSED_AFTER_MS,
    showsWithinMs: Long = PROMPT_SHOWS_WITHIN_MS,
): Boolean {
    if (withTimeoutOrNull(showsWithinMs) { focused.first { !it } } == null) return false
    while (true) {
        focused.first { it }
        if (withTimeoutOrNull(settleMs) { focused.first { !it } } == null) return true
    }
}

/**
 * What the reader and a conversation's cards say for Save as's and the screen lock's notices (#2764): one of
 * [MessageEffect.AttachmentNeedsUnlock], [MessageEffect.StillLocked], [MessageEffect.ScreenLockMissing],
 * [MessageEffect.AttachmentKeysUnavailable], [MessageEffect.UnlockBusy],
 * [MessageEffect.AttachmentSaved] or [MessageEffect.AttachmentNotSaved].
 */
internal fun attachmentNoticeText(effect: MessageEffect): Int =
    when (effect) {
        MessageEffect.AttachmentNeedsUnlock -> R.string.attachment_needs_unlock_open
        MessageEffect.StillLocked -> pgpRetryRefusedText()
        MessageEffect.ScreenLockMissing -> R.string.app_lock_no_credential
        MessageEffect.AttachmentKeysUnavailable -> R.string.pgp_failure_keys_unavailable
        MessageEffect.UnlockBusy -> R.string.unlock_busy
        MessageEffect.AttachmentSaved -> R.string.attachment_saved
        is MessageEffect.AttachmentNotSaved ->
            when (effect.reason) {
                SaveRefusal.FAILED -> R.string.attachment_cant_save
                SaveRefusal.NEEDS_UNLOCK -> R.string.attachment_needs_unlock_save
                SaveRefusal.NO_SCREEN_LOCK -> R.string.app_lock_no_credential
                SaveRefusal.KEYS_UNAVAILABLE -> R.string.pgp_failure_keys_unavailable
            }
        else -> error("Not an attachment notice: $effect")
    }

/**
 * What a one-click unsubscribe's [outcome] says (#3161), in the reader and a conversation's cards. [hasOtherWay]:
 * one-click was dropped and the message still offers an email or a web page, which the next tap uses, so the text
 * says so; else it asks for no tap, except "try again" while one-click is kept after no connection or no answer
 * (#3181 review).
 */
internal fun Resources.unsubscribeNoticeText(
    outcome: OneClickOutcome,
    hasOtherWay: Boolean,
): String {
    // One-click kept for the next tap after no connection or no answer: try again, nothing else.
    if (!hasOtherWay && outcome == OneClickOutcome.Network) return getString(R.string.unsubscribe_network)
    if (!hasOtherWay && outcome == OneClickOutcome.Timeout) return getString(R.string.unsubscribe_timeout)
    val text =
        when (outcome) {
            OneClickOutcome.Confirmed -> return getString(R.string.unsubscribe_done)
            OneClickOutcome.Network -> getString(R.string.unsubscribe_network_no_retry)
            OneClickOutcome.Timeout -> getString(R.string.unsubscribe_timeout_no_retry)
            OneClickOutcome.Redirected -> getString(R.string.unsubscribe_redirected)
            OneClickOutcome.Certificate -> getString(R.string.unsubscribe_certificate)
            OneClickOutcome.Failed -> getString(R.string.unsubscribe_one_click_failed)
            is OneClickOutcome.Refused ->
                if (outcome.status == 404 || outcome.status == 410) {
                    getString(R.string.unsubscribe_link_gone)
                } else {
                    getString(R.string.unsubscribe_refused, outcome.status)
                }
        }
    return if (hasOtherWay) text + " " + getString(R.string.unsubscribe_try_another_way) else text
}

/** What a refused action says (#1383: the reader and a conversation's expanded messages). */
internal fun actionRefusalText(reason: ActionRefusal): Int =
    when (reason) {
        ActionRefusal.NO_ARCHIVE_FOLDER -> R.string.action_no_archive_folder
        ActionRefusal.ALREADY_ARCHIVED -> R.string.conversation_already_archived
        ActionRefusal.CANNOT_SNOOZE -> R.string.snooze_no_message_id
        ActionRefusal.WAKING -> R.string.snooze_waking_try_again
        ActionRefusal.LEAVING_WHILE_WAKING -> R.string.action_waking
        ActionRefusal.FAILED -> R.string.action_not_applied
    }
