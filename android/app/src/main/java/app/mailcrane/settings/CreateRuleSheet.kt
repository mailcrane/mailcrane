package app.mailcrane.settings

import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.RadioButton
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.hilt.navigation.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import app.mailcrane.R
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.RulePrefill
import app.mailcrane.core.RulesCore
import app.mailcrane.core.RulesFailure
import app.mailcrane.ui.components.CollectPending
import app.mailcrane.ui.folders.folderName
import app.mailcrane.ui.folders.takesMoves
import app.mailcrane.ui.text.isolate
import app.mailcrane.ui.theme.outlinedButtonBorder
import dagger.hilt.android.lifecycle.HiltViewModel
import javax.inject.Inject

/** What the quick sheet's rule matches (#2334). */
enum class QuickMatch {
    SENDER,
    DOMAIN,
    LIST,
    SUBJECT,
    ;

    /** The value [prefill] holds for this match; null when the message lacks it, so the sheet doesn't offer it. */
    fun value(prefill: RulePrefill): String? =
        when (this) {
            SENDER -> prefill.fromAddress
            DOMAIN -> prefill.fromDomain
            LIST -> prefill.listId
            SUBJECT -> prefill.subject
            // A sender shown with U+FFFD can't be matched (#2585): not offered, while the list or subject still is
            // (#2860 review).
        }?.takeIf { it.isNotBlank() && (this == LIST || this == SUBJECT || RuleDraft.canMatchSender(it)) }

    /** The condition this match makes of [prefill]'s value (empty text when the message lacks it). */
    fun condition(prefill: RulePrefill): ConditionDraft {
        val text = value(prefill).orEmpty()
        return when (this) {
            SENDER, DOMAIN -> ConditionDraft(ConditionKind.FROM, text)
            LIST -> ConditionDraft(ConditionKind.LIST_ID, text)
            SUBJECT -> ConditionDraft(ConditionKind.SUBJECT, text)
        }
    }

    companion object {
        /** The matches [prefill] offers, in the sheet's order. */
        fun offered(prefill: RulePrefill): List<QuickMatch> = entries.filter { it.value(prefill) != null }

        /** The first choice: the list when there is one, else the sender (#2334); null when nothing can match. */
        fun default(prefill: RulePrefill): QuickMatch? =
            if (LIST.value(prefill) != null) LIST else offered(prefill).firstOrNull()
    }
}

/** What the message's prefill lookup found (#2334). */
sealed interface PrefillLookup {
    data object Loading : PrefillLookup

    /** The message is gone, or nothing in it can be matched. */
    data object Gone : PrefillLookup

    data object Failed : PrefillLookup

    data class Found(
        val prefill: RulePrefill,
    ) : PrefillLookup
}

/** Reads what a rule made from a message starts with (#2334). */
@HiltViewModel
class CreateRuleViewModel
    @Inject
    constructor(
        private val core: RulesCore,
    ) : ViewModel() {
        suspend fun find(messageId: Long): PrefillLookup =
            try {
                core.rulePrefillForMessage(messageId)?.let { PrefillLookup.Found(it) } ?: PrefillLookup.Gone
            } catch (_: RulesFailure) {
                PrefillLookup.Failed
            }
    }

/**
 * "Create rule from this message" (#2334): looks the message up, then shows [QuickRuleSheet] for the message's own
 * account. [onClose] ends it: with a note to say (a string resource and a count, or -1) once a rule was saved or the
 * message is gone, with null when the user cancelled. [onMore] opens the full editor with the same rule.
 */
@Composable
fun CreateRuleFromMessage(
    messageId: Long,
    onClose: (Pair<Int, Int>?) -> Unit,
    onMore: (accountId: Long, draft: RuleDraft) -> Unit,
    loader: CreateRuleViewModel = hiltViewModel(),
) {
    var lookup by remember(messageId) { mutableStateOf<PrefillLookup>(PrefillLookup.Loading) }
    LaunchedEffect(messageId) { lookup = loader.find(messageId) }
    when (val found = lookup) {
        PrefillLookup.Loading -> Unit
        PrefillLookup.Gone ->
            LaunchedEffect(found) { onClose(R.string.rules_quick_gone to -1) }
        PrefillLookup.Failed ->
            LaunchedEffect(found) { onClose(R.string.rules_failed to -1) }
        is PrefillLookup.Found -> {
            if (QuickMatch.default(found.prefill) == null) {
                LaunchedEffect(found) { onClose(R.string.rules_quick_nothing to -1) }
            } else {
                QuickRuleSheet(
                    prefill = found.prefill,
                    stateKey = "quick-rule-$messageId",
                    onClose = onClose,
                    onMore = onMore,
                    viewModel =
                        hiltViewModel<RulesViewModel, RulesViewModel.Factory>(
                            key = "rules-quick-${found.prefill.accountId}",
                            creationCallback = { factory -> factory.create(found.prefill.accountId) },
                        ),
                )
            }
        }
    }
}

/** What the sheet does to a match: Move to a folder, Archive, Mark read or Delete (#2334). */
private enum class QuickDo(
    val kind: ActionKind,
) {
    MOVE(ActionKind.MOVE),
    ARCHIVE(ActionKind.ARCHIVE),
    MARK_READ(ActionKind.MARK_READ),
    DELETE(ActionKind.DELETE),
}

/**
 * The quick sheet (#2334): what to match, what to do, a count of the inbox mail it matches now, and "Also apply
 * now". The choices survive a rotation; the count is read again. [stateKey] names them, because a rotation can move
 * the sheet from one pane to two, and a position-based key would start it over (#2860 QA).
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun QuickRuleSheet(
    prefill: RulePrefill,
    stateKey: String,
    onClose: (Pair<Int, Int>?) -> Unit,
    onMore: (accountId: Long, draft: RuleDraft) -> Unit,
    viewModel: RulesViewModel,
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val preview by viewModel.preview.collectAsStateWithLifecycle()
    val quick by viewModel.quick.collectAsStateWithLifecycle()
    val resources = LocalResources.current
    val offered = remember(prefill) { QuickMatch.offered(prefill) }
    val firstMatch = QuickMatch.default(prefill) ?: QuickMatch.SENDER
    var match by rememberSaveable(key = "$stateKey-match") { mutableStateOf(firstMatch) }
    var doing by rememberSaveable(key = "$stateKey-doing") { mutableStateOf(QuickDo.ARCHIVE) }
    var folderId by rememberSaveable(key = "$stateKey-folderId") { mutableStateOf<Long?>(null) }
    var applyNow by rememberSaveable(key = "$stateKey-applyNow") { mutableStateOf(false) }
    var askDelete by rememberSaveable(key = "$stateKey-askDelete") { mutableStateOf(false) }
    val target = folderId.takeIf { doing == QuickDo.MOVE }
    val draft =
        RuleDraft.fromPrefill(prefill, match, ActionDraft(doing.kind, target))
    val inbox = state.folders.firstOrNull { it.role == FolderRole.INBOX }
    val snackbar = remember { SnackbarHostState() }
    CollectPending(viewModel.results) { (res, n) ->
        snackbar.showSnackbar(if (n >= 0) resources.getQuantityString(res, n, n) else resources.getString(res))
    }
    // The count follows the choice; it is held only while the sheet is there, as the editor's is.
    val activity = LocalActivity.current
    DisposableEffect(viewModel) {
        viewModel.screenAttached(true)
        onDispose {
            if (activity?.isChangingConfigurations != true) {
                viewModel.screenAttached(false)
                viewModel.quickClosed()
            }
        }
    }
    LaunchedEffect(draft) { viewModel.editorChanged(draft) }
    LaunchedEffect(quick) { (quick as? QuickSave.Done)?.let { onClose(it.note) } }
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(
        onDismissRequest = { onClose(null) },
        sheetState = sheetState,
        modifier = Modifier.testTag(QUICK_SHEET_TAG),
    ) {
        Column(
            Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 24.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Text(
                stringResource(R.string.rules_quick_title),
                style = MaterialTheme.typography.titleLarge,
                modifier = Modifier.semantics { heading() },
            )
            Text(
                stringResource(R.string.rules_quick_match),
                style = MaterialTheme.typography.titleSmall,
                modifier = Modifier.padding(top = 8.dp).semantics { heading() },
            )
            Column(Modifier.selectableGroup()) {
                offered.forEach { option ->
                    val value = isolate(option.value(prefill).orEmpty())
                    ChoiceRow(
                        label = stringResource(matchLabel(option), value),
                        selected = match == option,
                        tag = "$QUICK_MATCH_TAG-${option.name}",
                    ) { match = option }
                }
            }
            Text(
                stringResource(R.string.rules_quick_do),
                style = MaterialTheme.typography.titleSmall,
                modifier = Modifier.padding(top = 8.dp).semantics { heading() },
            )
            Column(Modifier.selectableGroup()) {
                QuickDo.entries.forEach { option ->
                    ChoiceRow(
                        label = stringResource(option.kind.label),
                        selected = doing == option,
                        tag = "$QUICK_DO_TAG-${option.name}",
                    ) { doing = option }
                }
            }
            if (doing == QuickDo.MOVE) {
                FolderPick(
                    folders = state.folders.filter { it.takesMoves && it.id != prefill.folderId },
                    chosen = folderId,
                    onChoose = { folderId = it },
                )
            }
            if (inbox != null) {
                Text(
                    previewLine(preview),
                    style = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier.padding(vertical = 8.dp).testTag(QUICK_PREVIEW_TAG),
                )
                Row(
                    Modifier
                        .fillMaxWidth()
                        .heightIn(min = 48.dp)
                        .toggleable(value = applyNow, role = Role.Switch, onValueChange = { applyNow = it })
                        .testTag(QUICK_APPLY_TAG),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(stringResource(R.string.rules_quick_apply), Modifier.weight(1f))
                    Switch(checked = applyNow, onCheckedChange = null)
                }
            }
            // A FlowRow, so large text puts Save on a line of its own rather than one letter per line (#2860 QA).
            FlowRow(
                Modifier.fillMaxWidth().padding(vertical = 8.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
            ) {
                TextButton(onClick = { onClose(null) }) { Text(stringResource(R.string.rules_cancel)) }
                TextButton(
                    enabled = quick == QuickSave.Idle,
                    onClick = { onMore(prefill.accountId, draft) },
                ) {
                    Text(stringResource(R.string.rules_quick_more))
                }
                Button(
                    enabled = quick == QuickSave.Idle && (doing != QuickDo.MOVE || target != null),
                    onClick = {
                        if (applyNow && inbox != null && doing == QuickDo.DELETE) {
                            askDelete = true
                        } else {
                            viewModel.saveQuick(
                                draft,
                                applyNow && inbox != null,
                                inbox?.id,
                                madeUpRuleName(draft, state.folders, resources),
                            )
                        }
                    },
                    modifier = Modifier.testTag(QUICK_SAVE_TAG),
                ) { Text(stringResource(R.string.rules_save)) }
            }
            Box(Modifier.fillMaxWidth()) { SnackbarHost(snackbar) }
        }
    }
    if (askDelete) {
        val count = (preview as? RulePreviewState.Ready)?.matched
        AlertDialog(
            onDismissRequest = { askDelete = false },
            text = {
                Text(
                    if (count != null && count > 0) {
                        pluralStringResource(R.plurals.rules_quick_delete_confirm, count, count)
                    } else {
                        stringResource(R.string.rules_quick_delete_confirm_unknown)
                    },
                )
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        askDelete = false
                        viewModel.saveQuick(draft, true, inbox?.id, madeUpRuleName(draft, state.folders, resources))
                    },
                    modifier = Modifier.testTag(QUICK_DELETE_CONFIRM_TAG),
                ) { Text(stringResource(R.string.rule_act_delete)) }
            },
            dismissButton = {
                TextButton(onClick = { askDelete = false }) { Text(stringResource(R.string.rules_cancel)) }
            },
        )
    }
}

private fun matchLabel(match: QuickMatch): Int =
    when (match) {
        QuickMatch.SENDER -> R.string.rules_quick_match_sender
        QuickMatch.DOMAIN -> R.string.rules_quick_match_domain
        QuickMatch.LIST -> R.string.rules_quick_match_list
        QuickMatch.SUBJECT -> R.string.rules_quick_match_subject
    }

/**
 * One radio row at least 48 dp tall, its text wrapped as far as it needs: the end of an address is what tells two
 * rules apart, so it is never cut (#2860 QA).
 */
@Composable
private fun ChoiceRow(
    label: String,
    selected: Boolean,
    tag: String,
    onSelect: () -> Unit,
) {
    Row(
        Modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .selectable(selected = selected, role = Role.RadioButton, onClick = onSelect)
            .testTag(tag),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        RadioButton(selected = selected, onClick = null)
        Text(
            label,
            modifier = Modifier.padding(start = 12.dp),
        )
    }
}

@Composable
private fun FolderPick(
    folders: List<FolderSummary>,
    chosen: Long?,
    onChoose: (Long) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    val name = folders.firstOrNull { it.id == chosen }?.let { folderName(it) }
    Box(Modifier.fillMaxWidth().padding(start = 36.dp)) {
        OutlinedButton(
            onClick = { open = true },
            modifier = Modifier.heightIn(min = 48.dp).testTag(QUICK_FOLDER_TAG),
            border = outlinedButtonBorder(),
        ) {
            Text(
                name?.let { isolate(it) } ?: stringResource(R.string.rules_quick_pick_folder),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            folders.forEach { folder ->
                DropdownMenuItem(
                    text = { Text(isolate(folderName(folder))) },
                    onClick = {
                        open = false
                        onChoose(folder.id)
                    },
                )
            }
        }
    }
}

@Composable
private fun previewLine(preview: RulePreviewState): String =
    when (preview) {
        is RulePreviewState.Ready ->
            if (preview.matched == 0) {
                stringResource(R.string.rules_preview_none)
            } else {
                pluralStringResource(R.plurals.rules_preview_count, preview.matched, preview.matched)
            }
        RulePreviewState.Unavailable -> stringResource(R.string.rules_preview_unavailable)
        else -> stringResource(R.string.rules_preview_checking)
    }

internal const val QUICK_SHEET_TAG = "quick-rule-sheet"
internal const val QUICK_MATCH_TAG = "quick-match"
internal const val QUICK_DO_TAG = "quick-do"
internal const val QUICK_FOLDER_TAG = "quick-folder"
internal const val QUICK_PREVIEW_TAG = "quick-preview"
internal const val QUICK_APPLY_TAG = "quick-apply"
internal const val QUICK_SAVE_TAG = "quick-save"
internal const val QUICK_DELETE_CONFIRM_TAG = "quick-delete-confirm"
