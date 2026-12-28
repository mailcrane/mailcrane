package app.mailcrane.ui.compose

import android.Manifest
import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Checkbox
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExposedDropdownMenu
import androidx.compose.material3.ExposedDropdownMenuAnchorType
import androidx.compose.material3.ExposedDropdownMenuBox
import androidx.compose.material3.ExposedDropdownMenuDefaults
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.toggleableState
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import app.mailcrane.R
import app.mailcrane.contacts.RecipientSuggestion
import app.mailcrane.core.Priority
import app.mailcrane.core.RecipientField
import app.mailcrane.core.ReplyKind
import app.mailcrane.security.CryptoUi
import app.mailcrane.settings.ChoiceDialog
import app.mailcrane.settings.ChoiceOption
import app.mailcrane.ui.components.CollectPending
import app.mailcrane.ui.components.MailcraneTopBar
import app.mailcrane.ui.components.readableWidth
import app.mailcrane.ui.text.StripBidiOnCopy
import app.mailcrane.ui.text.isolate
import app.mailcrane.ui.text.ltrIsolate
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

/**
 * Writes a new message from account [accountId]. [onDone] is called once it is sent or closed. [session] is new for
 * each opening of the screen (#1981); required, so no caller can leave out the guard against a closing screen.
 */
@Composable
fun ComposeScreen(
    accountId: Long,
    onDone: (ComposeResult) -> Unit,
    session: Long,
    modifier: Modifier = Modifier,
    reply: ReplyRequest? = null,
    draft: DraftRequest? = null,
    prefill: ComposePrefill? = null,
    viewModel: ComposeViewModel = hiltViewModel(),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    LaunchedEffect(viewModel, session, accountId, reply, draft, prefill) {
        viewModel.start(accountId, reply, draft, prefill, session)
    }
    LaunchedEffect(state.result) {
        state.result?.let {
            viewModel.reset()
            onDone(it)
        }
    }
    // Gone for good without closing (an account switch, the app lock): a send still running is said by the host
    // when it ends, not when the next Compose opens (#2853 review). A rotation keeps the message.
    val activity = LocalActivity.current
    DisposableEffect(viewModel, session) {
        onDispose { if (activity?.isChangingConfigurations != true) viewModel.screenGone(session) }
    }
    BackHandler(onBack = viewModel::requestClose)
    val askPermission =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { viewModel.contactsAnswered() }
    val context = LocalContext.current
    // A pick goes into the view model's state before it is read (#1960), so Send stays off until it is in, closing
    // waits for it, and a rotation reads it again rather than losing it.
    val pickFiles =
        rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
            viewModel.filesPicked(uris.map(Uri::toString))
        }
    // Files another app shared (#1341), read in like a pick, with what is left of the limit. A rotation during the
    // read starts it again; nothing was added yet, so nothing is attached twice. Closing waits for it (the view
    // model's closeWhenRead), so the screen, and this read, stays until it ends or times out.
    val shared = state.sharedFiles
    val granted = state.sharedFilesGranted
    LaunchedEffect(viewModel, shared) {
        if (shared.isNullOrEmpty()) return@LaunchedEffect
        val attached =
            viewModel.state.value.attachments
                .sumOf { it.bytes.size.toLong() }
        val picked = readSharedFiles(context, shared.map(Uri::parse), MAX_ATTACHMENT_BYTES - attached, granted)
        viewModel.sharedFilesRead(shared, picked)
    }
    // Files picked with Attach (#1960), read the same way: only what fits beside the files already attached is read
    // in (#1315). A second pick during the read starts it again with both picks; only the read of the whole list is
    // taken, so nothing is attached twice.
    val pickedFiles = state.pickedFiles
    LaunchedEffect(viewModel, pickedFiles) {
        if (pickedFiles.isNullOrEmpty()) return@LaunchedEffect
        val attached =
            viewModel.state.value.attachments
                .sumOf { it.bytes.size.toLong() }
        val picked = readPickedFiles(context, pickedFiles.map(Uri::parse), MAX_ATTACHMENT_BYTES - attached)
        viewModel.pickedFilesRead(pickedFiles, picked)
    }
    // A close pressed while files are still read is answered each time (#1959), in a snackbar, which shows wherever the
    // form is scrolled. A press replaces the one still showing, so TalkBack reads it again; it goes once the wait ends.
    val snackbar = remember { SnackbarHostState() }
    val resources = LocalResources.current
    val scope = rememberCoroutineScope()
    val closeNotice = remember { arrayOfNulls<Job>(1) }
    CollectPending(viewModel.notices) { notice ->
        // The wait may have ended between the press and this (#2025 review): then there is nothing left to wait for.
        if (notice == ComposeNotice.CLOSE_AFTER_FILES && !viewModel.state.value.closeWhenRead) return@CollectPending
        val text =
            when (notice) {
                ComposeNotice.CLOSE_AFTER_FILES -> resources.getString(R.string.compose_close_after_files)
            }
        closeNotice[0]?.cancel()
        closeNotice[0] = scope.launch { snackbar.showSnackbar(text) }
    }
    LaunchedEffect(state.closeWhenRead) {
        if (!state.closeWhenRead) closeNotice[0]?.cancel()
    }
    ComposeContent(
        state = state,
        snackbar = snackbar,
        actions =
            ComposeActions(
                onFromChoice = viewModel::onFromChoice,
                onRecipientInput = viewModel::onRecipientInput,
                onCommitRecipient = viewModel::commitRecipient,
                onRemoveRecipient = viewModel::removeRecipient,
                onEditLastRecipient = viewModel::editLastRecipient,
                onShowCcBcc = viewModel::showCcBcc,
                onSubjectChange = viewModel::onSubjectChange,
                onBodyChange = viewModel::onBodyChange,
                currentState = { viewModel.state.value },
                onSend = viewModel::send,
                onSchedule = viewModel::schedule,
                onClose = viewModel::requestClose,
                onDiscard = viewModel::requestDiscard,
                onConfirmDiscard = viewModel::confirmDiscard,
                onKeepEditing = viewModel::keepEditing,
                onDismissError = viewModel::dismissError,
                onPickSuggestion = viewModel::pickSuggestion,
                onAllowContacts = { askPermission.launch(Manifest.permission.READ_CONTACTS) },
                onDeclineContacts = viewModel::contactsAnswered,
                onAttach = { pickFiles.launch(arrayOf("*/*")) },
                rich =
                    RichTextActions(
                        onFormat = viewModel::format,
                        onLink = viewModel::link,
                        onList = viewModel::list,
                        onPlainTextOnly = viewModel::setPlainTextOnly,
                    ),
                onRemoveAttachment = viewModel::removeAttachment,
                onDismissAttachNotice = viewModel::dismissAttachNotice,
                onRemoveForwarded = viewModel::removeForwarded,
                onPriority = viewModel::setPriority,
                onRequestReadReceipt = viewModel::setRequestReadReceipt,
                onEncrypt = viewModel::setEncrypt,
                onSign = viewModel::setSign,
                onSendUnencrypted = viewModel::sendUnencrypted,
                onCancelMissingKeys = viewModel::cancelMissingKeys,
                onSendWithoutAttachment = viewModel::sendWithoutAttachment,
                onAddForgottenAttachment = {
                    viewModel.cancelForgotAttachment()
                    pickFiles.launch(arrayOf("*/*"))
                },
                onCancelForgotAttachment = viewModel::cancelForgotAttachment,
                onConfirmPlainReply = viewModel::confirmPlainReply,
                onKeepEncrypted = viewModel::keepEncrypted,
            ),
        modifier = modifier,
    )
}

/** What the compose screen can ask its view model to do. */
data class ComposeActions(
    val onFromChoice: (FromChoice) -> Unit = {},
    val onRecipientInput: (RecipientField, String) -> Unit = { _, _ -> },
    val onCommitRecipient: (RecipientField) -> Unit = {},
    val onRemoveRecipient: (RecipientField, Int) -> Unit = { _, _ -> },
    val onEditLastRecipient: (RecipientField) -> Unit = {},
    val onShowCcBcc: () -> Unit = {},
    /** The subject text, and the subject revision it was typed against (#429). */
    val onSubjectChange: (String, Long) -> Unit = { _, _ -> },
    /** The body text, and the body revision it was typed against (#419). */
    val onBodyChange: (String, Long) -> Unit = { _, _ -> },
    /** The view model's state right now, ahead of the composed state while edits are in flight (#419). */
    val currentState: (() -> ComposeUiState)? = null,
    val onSend: () -> Unit = {},
    val onSchedule: (Long) -> Unit = {},
    val onClose: () -> Unit = {},
    val onDiscard: () -> Unit = {},
    val onConfirmDiscard: () -> Unit = {},
    val onKeepEditing: () -> Unit = {},
    val onDismissError: () -> Unit = {},
    val onPickSuggestion: (RecipientField, RecipientSuggestion) -> Unit = { _, _ -> },
    val onAttach: () -> Unit = {},
    val rich: RichTextActions = RichTextActions(),
    val onRemoveAttachment: (Int) -> Unit = {},
    /** Closes the notice about picked files that weren't attached (#1315). */
    val onDismissAttachNotice: () -> Unit = {},
    /** Leaves a forward's original file out, by its position (#1349). */
    val onRemoveForwarded: (UInt) -> Unit = {},
    val onAllowContacts: () -> Unit = {},
    val onDeclineContacts: () -> Unit = {},
    /** The priority picked in More options (#264). */
    val onPriority: (Priority) -> Unit = {},
    /** "Request read receipt" turned on or off in More options (#264). */
    val onRequestReadReceipt: (Boolean) -> Unit = {},
    /** Encrypt turned on or off (#529, behind the crypto flag). */
    val onEncrypt: (Boolean) -> Unit = {},
    /** Sign turned on or off (#529, behind the crypto flag). */
    val onSign: (Boolean) -> Unit = {},
    /** "Send unencrypted" after recipients with no key (#529). */
    val onSendUnencrypted: () -> Unit = {},
    /** Cancel, or the dialog dismissed, after recipients with no key (#529): nothing is sent. */
    val onCancelMissingKeys: () -> Unit = {},
    /** "Send anyway" after "Forgot the attachment?" (#3019): sends, or schedules, as it was going to. */
    val onSendWithoutAttachment: () -> Unit = {},
    /** "Add attachment" after "Forgot the attachment?" (#3019): nothing is sent; the file picker opens. */
    val onAddForgottenAttachment: () -> Unit = {},
    /** "Forgot the attachment?" dismissed (#3019): nothing is sent. */
    val onCancelForgotAttachment: () -> Unit = {},
    /** Encryption turned off on a reply to encrypted mail, as confirmed (#529). */
    val onConfirmPlainReply: () -> Unit = {},
    /** A reply to encrypted mail kept encrypted (#529). */
    val onKeepEncrypted: () -> Unit = {},
)

/**
 * The screen's title: what the user is writing, not always "New message" (#1392). A reply or forward is known from
 * the first frame (its request is in the state before the quote loads), so the title doesn't change under them.
 */
@StringRes
internal fun composeTitle(state: ComposeUiState): Int =
    when {
        state.openedDraft != null -> R.string.compose_title_draft
        else ->
            when (state.prefilledFor?.kind) {
                ReplyKind.REPLY -> R.string.compose_title_reply
                ReplyKind.REPLY_ALL -> R.string.compose_title_reply_all
                ReplyKind.FORWARD -> R.string.compose_title_forward
                null -> R.string.compose_title
            }
    }

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ComposeContent(
    state: ComposeUiState,
    actions: ComposeActions,
    modifier: Modifier = Modifier,
    snackbar: SnackbarHostState = remember { SnackbarHostState() },
) {
    Scaffold(
        modifier = modifier,
        // Above the keyboard (#2025 review): edge-to-edge, the window doesn't shrink for it.
        snackbarHost = { SnackbarHost(snackbar, Modifier.imePadding()) },
        topBar = {
            Column {
                MailcraneTopBar(
                    // One line, never broken mid-word under the actions (#340). At large text "New message" shrinks just
                    // enough to show whole beside them (#1084, #1106 QA), down to 16 sp; past that it goes whole on a
                    // line under them rather than "New …" (#1379).
                    title = stringResource(composeTitle(state)),
                    navigationIcon = {
                        IconButton(onClick = actions.onClose, enabled = !state.sending) {
                            Icon(
                                painterResource(R.drawable.ic_mc_close),
                                contentDescription = stringResource(R.string.compose_close),
                            )
                        }
                    },
                    // Attach and Send stay in the bar; scheduling and discarding are in "More options", so
                    // a phone-width bar leaves the title room for one line (#340).
                    actions = {
                        IconButton(onClick = actions.onAttach, enabled = !state.sending && !state.loadingContent) {
                            Icon(
                                painter = painterResource(R.drawable.ic_mc_attach),
                                contentDescription = stringResource(R.string.compose_attach),
                            )
                        }
                        SendButton(state, actions.onSend)
                        ComposeMoreMenu(state, actions)
                    },
                )
                if (state.sending) SendingBar()
            }
        },
    ) { padding ->
        Column(
            modifier =
                Modifier
                    .fillMaxSize()
                    .padding(padding)
                    .consumeWindowInsets(padding)
                    .imePadding()
                    .verticalScroll(rememberScrollState()),
            // The form keeps to a readable width on a wide screen, centred (#1451); the scroll stays full width, so
            // a swipe in the margin scrolls it too.
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Column(Modifier.readableWidth()) {
                state.error?.let { ErrorBanner(it, state.errorAddresses, actions.onDismissError) }
                // Nothing can be edited while sending, or while a draft or reply loads: the load overwrites the
                // whole form (#435).
                val editable = !state.sending && !state.loadingContent
                if (state.showFromPicker) {
                    FromPicker(
                        state.fromChoices,
                        state.selectedFrom,
                        editable,
                        actions.onFromChoice,
                    )
                    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                }
                // Why Send is off: From has no server (#1493). Not dismissable; it holds while From is that account.
                if (state.fromHasNoServer) {
                    Text(
                        stringResource(
                            if (state.sendableAccounts.isEmpty()) {
                                R.string.compose_no_server_add_account
                            } else {
                                R.string.compose_error_no_server
                            },
                        ),
                        color = MaterialTheme.colorScheme.error,
                        style = MaterialTheme.typography.bodyMedium,
                        modifier =
                            Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 16.dp, vertical = 12.dp)
                                .testTag("compose-no-server"),
                    )
                    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                }
                Recipient(RecipientField.TO, R.string.compose_to, state, actions, editable) {
                    if (!state.showCcBcc) {
                        TextButton(onClick = actions.onShowCcBcc, enabled = editable) {
                            Text(stringResource(R.string.compose_cc_bcc))
                        }
                    }
                }
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                if (state.showCcBcc) {
                    Recipient(RecipientField.CC, R.string.compose_cc, state, actions, editable)
                    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                    Recipient(RecipientField.BCC, R.string.compose_bcc, state, actions, editable)
                    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                }
                OutsideNote(state.outsideRecipients, state.outsideOf)
                // Why the draft doesn't sync (#2574): not dismissable; it goes once the address is fixed or removed.
                state.unsyncedRecipient()?.let { label ->
                    Text(
                        stringResource(R.string.compose_draft_not_synced, isolate(label)),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        style = MaterialTheme.typography.bodySmall,
                        modifier =
                            Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 16.dp, vertical = 8.dp)
                                .testTag("compose-draft-not-synced"),
                    )
                    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                }
                // A Bcc-only entry that isn't valid (#2619): the draft syncs, so it's named without "Not synced".
                state.invalidBccRecipient()?.let { label ->
                    Text(
                        stringResource(R.string.compose_bcc_invalid, isolate(label)),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        style = MaterialTheme.typography.bodySmall,
                        modifier =
                            Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 16.dp, vertical = 8.dp)
                                .testTag("compose-bcc-invalid"),
                    )
                    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                }
                // Behind the crypto flag (#529): nothing of it shows in a build without it.
                val crypto = CryptoUi.enabled
                if (crypto) {
                    ComposeSecurityRow(state, editable, actions.onEncrypt, actions.onSign)
                    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                }
                SubjectField(
                    state = state,
                    onSubjectChange = actions.onSubjectChange,
                    enabled = editable,
                    colors = plainFieldColors(),
                    currentState = actions.currentState,
                )
                if (crypto && state.encrypt) SubjectNotEncryptedNote()
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                ComposeAttachments(
                    state,
                    actions.onRemoveAttachment,
                    actions.onDismissAttachNotice,
                    actions.onRemoveForwarded,
                )
                if (state.loadingContent) {
                    val loading = stringResource(R.string.compose_loading_content)
                    LinearProgressIndicator(
                        modifier =
                            Modifier
                                .fillMaxWidth()
                                .testTag("compose-loading")
                                .semantics {
                                    contentDescription = loading
                                    liveRegion = LiveRegionMode.Polite
                                },
                    )
                }
                RichBodyField(
                    state = state,
                    onBodyChange = actions.onBodyChange,
                    actions = actions.rich,
                    enabled = editable,
                    colors = plainFieldColors(),
                    currentState = actions.currentState,
                )
            }
        }
    }
    if (state.confirmingDiscard) {
        AlertDialog(
            onDismissRequest = actions.onKeepEditing,
            title = { Text(stringResource(R.string.compose_discard_title)) },
            text = { Text(stringResource(R.string.compose_discard_text)) },
            confirmButton = {
                TextButton(
                    onClick = actions.onConfirmDiscard,
                ) { Text(stringResource(R.string.compose_discard_confirm)) }
            },
            dismissButton = {
                TextButton(onClick = actions.onKeepEditing) { Text(stringResource(R.string.compose_discard_keep)) }
            },
        )
    }
    if (state.forgotAttachment != null) {
        ForgotAttachmentDialog(
            onSendAnyway = actions.onSendWithoutAttachment,
            onAdd = actions.onAddForgottenAttachment,
            onCancel = actions.onCancelForgotAttachment,
        )
    }
    if (CryptoUi.enabled) {
        state.missingKeys?.let { MissingKeysDialog(it, actions.onSendUnencrypted, actions.onCancelMissingKeys) }
        if (state.confirmingPlainReply) {
            PlainReplyDialog(actions.onConfirmPlainReply, actions.onKeepEncrypted, state.originalEncrypted)
        }
    }
}

/**
 * "Forgot the attachment?" (#3019): the text mentions a file and none is attached. Adding one is the default button;
 * the title is a heading, so TalkBack starts there, and the buttons keep their 48 dp touch targets.
 */
@Composable
internal fun ForgotAttachmentDialog(
    onSendAnyway: () -> Unit,
    onAdd: () -> Unit,
    onCancel: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onCancel,
        title = {
            Text(
                stringResource(R.string.compose_forgot_attachment_title),
                Modifier.semantics { heading() },
            )
        },
        text = { Text(stringResource(R.string.compose_forgot_attachment_text)) },
        confirmButton = {
            TextButton(onClick = onAdd) { Text(stringResource(R.string.compose_forgot_attachment_add)) }
        },
        dismissButton = {
            TextButton(onClick = onSendAnyway) { Text(stringResource(R.string.compose_forgot_attachment_send)) }
        },
        modifier = Modifier.testTag("compose-forgot-attachment"),
    )
}

/**
 * "Sending…" in words with a progress bar, under the top bar while a message is sent or queued (#1314): building and
 * storing one with a large attachment can take a while, and a spinner in the Send button alone didn't say what was
 * going on. One live region, so TalkBack reads "Sending…" once.
 */
@Composable
private fun SendingBar() {
    Column(
        Modifier
            .fillMaxWidth()
            .testTag("compose-sending")
            .semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite },
    ) {
        LinearProgressIndicator(Modifier.fillMaxWidth().testTag("compose-sending-bar"))
        Text(
            text = stringResource(R.string.compose_sending),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
        )
    }
}

@Composable
private fun SendButton(
    state: ComposeUiState,
    onSend: () -> Unit,
) {
    // A filled icon button, the most prominent action in the bar; its label is read by TalkBack.
    val label = stringResource(if (state.sending) R.string.compose_sending else R.string.compose_send)
    FilledIconButton(
        onClick = onSend,
        enabled = state.canSend,
        modifier = Modifier.semantics { contentDescription = label },
    ) {
        if (state.sending) {
            CircularProgressIndicator(modifier = Modifier.size(ButtonDefaults.IconSize), strokeWidth = 2.dp)
        } else {
            Icon(painterResource(R.drawable.ic_mc_sent), contentDescription = null)
        }
    }
}

/**
 * "More options": schedule send (needs a valid recipient, as Send does), the priority (#264), with the current one
 * beside it, "Request read receipt" (#264) with its check box, and discard.
 */
@Composable
private fun ComposeMoreMenu(
    state: ComposeUiState,
    actions: ComposeActions,
) {
    var open by remember { mutableStateOf(false) }
    var scheduling by rememberSaveable { mutableStateOf(false) }
    var choosingPriority by rememberSaveable { mutableStateOf(false) }
    IconButton(onClick = { open = true }, enabled = !state.sending) {
        Icon(painterResource(R.drawable.ic_mc_more), contentDescription = stringResource(R.string.message_more))
    }
    DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
        DropdownMenuItem(
            text = { Text(stringResource(R.string.schedule_send)) },
            leadingIcon = { Icon(painterResource(R.drawable.ic_mc_snooze), contentDescription = null) },
            enabled = state.canSend,
            onClick = {
                open = false
                scheduling = true
            },
        )
        DropdownMenuItem(
            text = { Text(stringResource(R.string.compose_priority)) },
            // The exclamation mark means High, as on list rows, so it shows only when High is picked.
            leadingIcon = {
                if (state.priority == Priority.HIGH) {
                    Icon(painterResource(R.drawable.ic_mc_priority_high), contentDescription = null)
                } else {
                    Spacer(Modifier.size(24.dp))
                }
            },
            trailingIcon = { Text(stringResource(priorityLabel(state.priority))) },
            // A draft or reply still loading overwrites the whole form (#435), its priority too.
            enabled = !state.loadingContent,
            onClick = {
                open = false
                choosingPriority = true
            },
        )
        DropdownMenuItem(
            text = { Text(stringResource(R.string.compose_request_receipt)) },
            leadingIcon = { Spacer(Modifier.size(24.dp)) },
            // The row is the check box for TalkBack: one node that says its state, not a row and a box (#264).
            trailingIcon = { Checkbox(checked = state.requestReadReceipt, onCheckedChange = null) },
            // As the priority: a draft or reply still loading overwrites the whole form (#435).
            enabled = !state.loadingContent,
            onClick = {
                open = false
                actions.onRequestReadReceipt(!state.requestReadReceipt)
            },
            modifier =
                Modifier.testTag(COMPOSE_REQUEST_RECEIPT).semantics {
                    role = Role.Checkbox
                    toggleableState = ToggleableState(state.requestReadReceipt)
                },
        )
        DropdownMenuItem(
            text = { Text(stringResource(R.string.compose_discard)) },
            leadingIcon = { Icon(painterResource(R.drawable.ic_mc_trash), contentDescription = null) },
            onClick = {
                open = false
                actions.onDiscard()
            },
        )
    }
    if (scheduling) {
        ScheduleDialog(
            onPick = {
                scheduling = false
                actions.onSchedule(it)
            },
            onDismiss = { scheduling = false },
        )
    }
    if (choosingPriority) {
        ChoiceDialog(
            title = stringResource(R.string.compose_priority),
            options = PRIORITIES.map { ChoiceOption(it, stringResource(priorityLabel(it))) },
            selected = state.priority,
            onSelect = {
                choosingPriority = false
                actions.onPriority(it)
            },
            onDismiss = { choosingPriority = false },
        )
    }
}

/** The More options item that asks for a read receipt (#264), for tests. */
internal const val COMPOSE_REQUEST_RECEIPT = "compose-request-receipt"

/** The priorities Compose offers, most urgent first (#264). */
private val PRIORITIES = listOf(Priority.HIGH, Priority.NORMAL, Priority.LOW)

/** A priority's name in Compose (#264). */
@StringRes
internal fun priorityLabel(priority: Priority): Int =
    when (priority) {
        Priority.HIGH -> R.string.compose_priority_high
        Priority.NORMAL -> R.string.compose_priority_normal
        Priority.LOW -> R.string.compose_priority_low
    }

/**
 * The recipients outside the From account's own domains (#3020), next to the fields: information only, Send is never
 * held back. At most three are named, then how many more. Said when it changes (a polite live region), and its text
 * names the addresses, so the chips' tint is never the only sign. Nothing shows with none outside.
 */
@Composable
internal fun OutsideNote(
    outside: List<String>,
    ownDomains: List<String>,
) {
    if (outside.isEmpty()) return
    val named = outside.take(OUTSIDE_NAMED).joinToString(", ") { ltrIsolate(it) }
    val more = outside.size - OUTSIDE_NAMED
    val list =
        if (more > 0) pluralStringResource(R.plurals.compose_outside_more, more, named, more) else named
    val text =
        ownDomains.singleOrNull()?.let { stringResource(R.string.compose_outside_domain, ltrIsolate(it), list) }
            ?: stringResource(R.string.compose_outside_domains, list)
    Text(
        text,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        style = MaterialTheme.typography.bodySmall,
        modifier =
            Modifier
                .fillMaxWidth()
                .heightIn(min = 48.dp)
                .padding(horizontal = 16.dp, vertical = 12.dp)
                .semantics { liveRegion = LiveRegionMode.Polite }
                .testTag("compose-outside-note"),
    )
    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
}

/** How many outside recipients the note names before "and N more" (#3020). */
private const val OUTSIDE_NAMED = 3

@Composable
private fun Recipient(
    which: RecipientField,
    label: Int,
    state: ComposeUiState,
    actions: ComposeActions,
    enabled: Boolean,
    trailing: (@Composable () -> Unit)? = null,
) {
    // Bcc is never checked (#3020): nobody else sees it.
    val outside = if (which == RecipientField.BCC) emptySet() else state.outsideSet
    RecipientField(
        label = stringResource(label),
        state = state.field(which),
        onInput = { actions.onRecipientInput(which, it) },
        onCommit = { actions.onCommitRecipient(which) },
        onRemove = { actions.onRemoveRecipient(which, it) },
        onBackspaceWhenEmpty = { actions.onEditLastRecipient(which) },
        modifier = Modifier.testTag("compose-recipient-${which.name.lowercase()}"),
        enabled = enabled,
        trailing = trailing,
        // Whether each recipient has a key (#529), only behind the crypto flag.
        keyOf = { chip -> state.recipientKeys[chip.email.lowercase()].takeIf { CryptoUi.enabled } },
        isOutside = { chip -> chip.email.lowercase() in outside },
    )
    if (state.suggestionsFor == which) {
        RecipientSuggestions(state.suggestions) { actions.onPickSuggestion(which, it) }
    }
    if (which == RecipientField.TO && state.askContacts) {
        ContactsPrompt(onAllow = actions.onAllowContacts, onDecline = actions.onDeclineContacts)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun FromPicker(
    choices: List<FromChoice>,
    selected: FromChoice?,
    enabled: Boolean,
    onSelect: (FromChoice) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    val shown =
        when {
            selected == null -> ""
            fromNeedsAccount(choices, selected) ->
                stringResource(R.string.compose_from_in_account, selected.label, selected.group)
            else -> selected.label
        }
    // Copying the From line gives it without the isolates (#1449).
    StripBidiOnCopy {
        ExposedDropdownMenuBox(
            expanded = expanded,
            onExpandedChange = { if (enabled) expanded = it },
        ) {
            TextField(
                value = shown,
                onValueChange = {},
                readOnly = true,
                enabled = enabled,
                // Wraps instead of cutting the address off at large text sizes.
                maxLines = 3,
                label = { Text(stringResource(R.string.compose_from)) },
                trailingIcon = { ExposedDropdownMenuDefaults.TrailingIcon(expanded = expanded) },
                colors = plainFieldColors(),
                modifier =
                    Modifier.fillMaxWidth().menuAnchor(ExposedDropdownMenuAnchorType.PrimaryNotEditable, enabled),
            )
            ExposedDropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
                choices.forEachIndexed { i, choice ->
                    // Lines sit under their account's name when there is more than one account to tell apart (#1661).
                    fromHeadingAt(choices, i)?.let { heading ->
                        Text(
                            heading,
                            style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp).semantics { heading() },
                        )
                    }
                    DropdownMenuItem(
                        text = { Text(choice.label) },
                        onClick = {
                            onSelect(choice)
                            expanded = false
                        },
                    )
                }
            }
        }
    }
}

@Composable
private fun ErrorBanner(
    error: ComposeError,
    addresses: List<String>,
    onDismiss: () -> Unit,
) {
    Surface(
        color = MaterialTheme.colorScheme.errorContainer,
        contentColor = MaterialTheme.colorScheme.onErrorContainer,
        modifier = Modifier.fillMaxWidth().semantics { liveRegion = LiveRegionMode.Polite },
    ) {
        Row(
            modifier = Modifier.padding(start = 16.dp, top = 12.dp, bottom = 12.dp, end = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.Top,
        ) {
            Icon(
                painterResource(R.drawable.ic_mc_error),
                contentDescription = null,
                modifier = Modifier.padding(top = 2.dp),
            )
            Column(modifier = Modifier.weight(1f)) {
                Text(errorMessage(error, addresses), style = MaterialTheme.typography.bodyMedium)
                Text(stringResource(R.string.compose_error_kept), style = MaterialTheme.typography.bodySmall)
            }
            IconButton(onClick = onDismiss) {
                Icon(
                    painterResource(R.drawable.ic_mc_close),
                    contentDescription = stringResource(R.string.compose_error_dismiss),
                )
            }
        }
    }
}

@Composable
private fun errorMessage(
    error: ComposeError,
    addresses: List<String>,
): String =
    when (error) {
        ComposeError.ALL_REJECTED ->
            stringResource(R.string.compose_error_all_rejected, addresses.joinToString(", ") { ltrIsolate(it) })
        else -> stringResource(errorText(error))
    }

internal fun errorText(error: ComposeError): Int =
    when (error) {
        ComposeError.INVALID_RECIPIENTS -> R.string.compose_error_invalid_recipients
        ComposeError.NO_RECIPIENTS -> R.string.compose_error_no_recipients
        ComposeError.TOO_MANY_RECIPIENTS -> R.string.compose_error_too_many_recipients
        ComposeError.TOO_LARGE -> R.string.compose_error_too_large
        ComposeError.ACCOUNT_NOT_FOUND -> R.string.compose_error_account_not_found
        ComposeError.INVALID_SENDER -> R.string.compose_error_invalid_sender
        ComposeError.SENDER_NOT_IDENTITY -> R.string.compose_error_sender_not_identity
        ComposeError.NO_KEY_FOR_ALIAS -> R.string.compose_error_no_key_for_alias
        ComposeError.NO_OWN_KEY -> R.string.compose_error_no_own_key
        ComposeError.KEY_UNAVAILABLE -> R.string.compose_error_key_unavailable
        ComposeError.KEYS_NOT_CHECKED -> R.string.compose_error_keys_not_checked
        ComposeError.MISSING_CREDENTIALS -> R.string.compose_error_missing_credentials
        ComposeError.NO_SERVER -> R.string.compose_error_no_server
        ComposeError.SIGN_IN_AGAIN -> R.string.compose_error_sign_in_again
        ComposeError.APP_PASSWORD_REQUIRED -> R.string.compose_error_app_password
        ComposeError.STORAGE -> R.string.compose_error_storage
        ComposeError.CANNOT_CONNECT -> R.string.compose_error_cannot_connect
        ComposeError.TLS -> R.string.compose_error_tls
        ComposeError.STARTTLS_NOT_OFFERED -> R.string.compose_error_starttls
        ComposeError.AUTH -> R.string.compose_error_auth
        ComposeError.TIMEOUT -> R.string.compose_error_timeout
        ComposeError.ALL_REJECTED -> R.string.compose_error_all_rejected
        ComposeError.REFUSED_TEMPORARY -> R.string.compose_error_refused_temporary
        ComposeError.REFUSED_PERMANENT -> R.string.compose_error_refused_permanent
        ComposeError.UNEXPECTED -> R.string.compose_error_unexpected
        ComposeError.REPLY_UNAVAILABLE -> R.string.compose_error_reply_unavailable
        ComposeError.DRAFT_UNAVAILABLE -> R.string.compose_error_draft_unavailable
    }

@Composable
private fun plainFieldColors() =
    TextFieldDefaults.colors(
        focusedContainerColor = Color.Transparent,
        unfocusedContainerColor = Color.Transparent,
        disabledContainerColor = Color.Transparent,
        focusedIndicatorColor = Color.Transparent,
        unfocusedIndicatorColor = Color.Transparent,
        disabledIndicatorColor = Color.Transparent,
    )
