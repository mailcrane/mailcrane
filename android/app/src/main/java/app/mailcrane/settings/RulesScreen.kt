package app.mailcrane.settings

import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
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
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.minimumInteractiveComponentSize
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
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.testTag
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.max
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.RuleActionInfo
import app.mailcrane.core.RuleConditionInfo
import app.mailcrane.core.RuleInfo
import app.mailcrane.core.RuleInput
import app.mailcrane.core.RuleRunsOn
import app.mailcrane.core.RulesCore
import app.mailcrane.core.RulesFailure
import app.mailcrane.core.ServerRulesNotice
import app.mailcrane.core.SyncFailure
import app.mailcrane.ui.components.CollectPending
import app.mailcrane.ui.components.MailcraneTopBar
import app.mailcrane.ui.components.PendingEvents
import app.mailcrane.ui.components.tapThroughFling
import app.mailcrane.ui.folders.folderName
import app.mailcrane.ui.folders.takesMoves
import app.mailcrane.ui.text.isolate
import app.mailcrane.ui.text.ltrIsolate
import app.mailcrane.ui.theme.outlinedButtonBorder
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import java.io.Serializable

/** The kinds of condition the editor offers, in menu order. */
enum class ConditionKind(
    val label: Int,
    val needsText: Boolean,
) {
    FROM(R.string.rule_cond_from, true),
    TO_CC(R.string.rule_cond_to_cc, true),
    SUBJECT(R.string.rule_cond_subject, true),
    HAS_ATTACHMENT(R.string.rule_cond_attachment, false),
    LIST_ID(R.string.rule_cond_list_id, true),
    OLDER_THAN(R.string.rule_cond_older, true),
}

/** The kinds of action the editor offers, in menu order. */
enum class ActionKind(
    val label: Int,
) {
    MOVE(R.string.rule_act_move),
    MARK_READ(R.string.rule_act_read),
    FLAG(R.string.rule_act_flag),
    ARCHIVE(R.string.rule_act_archive),
    DELETE(R.string.rule_act_delete),
}

data class ConditionDraft(
    val kind: ConditionKind = ConditionKind.FROM,
    val text: String = "",
) : Serializable

data class ActionDraft(
    val kind: ActionKind = ActionKind.MOVE,
    val folderId: Long? = null,
) : Serializable

/** A rule being edited. [id] is null for a new one. */
data class RuleDraft(
    val id: Long? = null,
    val name: String = "",
    val enabled: Boolean = true,
    val matchAll: Boolean = true,
    val stopProcessing: Boolean = false,
    /** Only for this account (`false`: every account). */
    val thisAccountOnly: Boolean = true,
    val conditions: List<ConditionDraft> = listOf(ConditionDraft()),
    val actions: List<ActionDraft> = listOf(ActionDraft()),
) : Serializable {
    /** What the core needs, or null if something is missing. */
    fun toInput(accountId: Long): RuleInput? {
        if (name.isBlank()) return null
        val conds =
            conditions.map { c ->
                val t = c.text.trim()
                if (c.kind.needsText && t.isEmpty()) return null
                when (c.kind) {
                    ConditionKind.FROM -> RuleConditionInfo.From(t)
                    ConditionKind.TO_CC -> RuleConditionInfo.ToOrCc(t)
                    ConditionKind.SUBJECT -> RuleConditionInfo.Subject(t)
                    ConditionKind.HAS_ATTACHMENT -> RuleConditionInfo.HasAttachment
                    ConditionKind.LIST_ID -> RuleConditionInfo.ListId(t)
                    ConditionKind.OLDER_THAN -> RuleConditionInfo.OlderThanDays(t.toUIntOrNull() ?: return null)
                }
            }
        val acts =
            actions.map { a ->
                when (a.kind) {
                    ActionKind.MOVE -> RuleActionInfo.Move(a.folderId ?: return null)
                    ActionKind.MARK_READ -> RuleActionInfo.MarkRead
                    ActionKind.FLAG -> RuleActionInfo.Flag
                    ActionKind.ARCHIVE -> RuleActionInfo.Archive
                    ActionKind.DELETE -> RuleActionInfo.Delete
                }
            }
        if (conds.isEmpty() || acts.isEmpty()) return null
        return RuleInput(
            accountId = if (thisAccountOnly) accountId else null,
            name = name.trim(),
            enabled = enabled,
            matchAll = matchAll,
            stopProcessing = stopProcessing,
            conditions = conds,
            actions = acts,
        )
    }

    /**
     * This draft with every move into a folder that can't take messages (a virtual folder such as Gmail's
     * Starred, #390) cleared, so the editor asks for a real folder (#465). A target missing from [folders]
     * is kept: it may be another account's.
     */
    fun withoutVirtualTargets(folders: List<FolderSummary>): RuleDraft =
        copy(
            actions =
                actions.map { a ->
                    val target = folders.firstOrNull { it.id == a.folderId }
                    val virtual = a.kind == ActionKind.MOVE && target != null && !target.takesMoves
                    if (virtual) a.copy(folderId = null) else a
                },
        )

    companion object {
        /** "Create rule from this message": from this sender, move to … (the user picks). */
        fun fromSender(address: String): RuleDraft =
            RuleDraft(name = address, conditions = listOf(ConditionDraft(ConditionKind.FROM, address)))

        fun of(rule: RuleInfo): RuleDraft =
            RuleDraft(
                id = rule.id,
                name = rule.rule.name,
                enabled = rule.rule.enabled,
                matchAll = rule.rule.matchAll,
                stopProcessing = rule.rule.stopProcessing,
                thisAccountOnly = rule.rule.accountId != null,
                conditions =
                    rule.rule.conditions.map {
                        when (it) {
                            is RuleConditionInfo.From -> ConditionDraft(ConditionKind.FROM, it.text)
                            is RuleConditionInfo.ToOrCc -> ConditionDraft(ConditionKind.TO_CC, it.text)
                            is RuleConditionInfo.Subject -> ConditionDraft(ConditionKind.SUBJECT, it.text)
                            RuleConditionInfo.HasAttachment -> ConditionDraft(ConditionKind.HAS_ATTACHMENT)
                            is RuleConditionInfo.ListId -> ConditionDraft(ConditionKind.LIST_ID, it.id)
                            is RuleConditionInfo.OlderThanDays ->
                                ConditionDraft(ConditionKind.OLDER_THAN, it.days.toString())
                        }
                    },
                actions =
                    rule.rule.actions.map {
                        when (it) {
                            is RuleActionInfo.Move -> ActionDraft(ActionKind.MOVE, it.folderId)
                            RuleActionInfo.MarkRead -> ActionDraft(ActionKind.MARK_READ)
                            RuleActionInfo.Flag -> ActionDraft(ActionKind.FLAG)
                            RuleActionInfo.Archive -> ActionDraft(ActionKind.ARCHIVE)
                            RuleActionInfo.Delete -> ActionDraft(ActionKind.DELETE)
                        }
                    },
            )
    }
}

data class RulesState(
    val rules: List<RuleInfo> = emptyList(),
    val folders: List<FolderSummary> = emptyList(),
    val loading: Boolean = true,
    /**
     * Whether [rules] has come from the core at least once. False while the first load runs and after it failed,
     * when an empty list says nothing about whether a rule exists (#1391 self-review).
     */
    val rulesLoaded: Boolean = false,
    /** Where each rule runs, by rule id (M4-23). Missing: unmarked. */
    val locations: Map<Long, RuleRunsOn> = emptyMap(),
    /** This account's server runs another filter script, so its rules stay here. */
    val notice: ServerRulesNotice? = null,
) {
    /** Whether any rule shows where it runs. */
    val showsLocations: Boolean get() = locations.values.any { it != RuleRunsOn.UNMARKED }
}

@HiltViewModel(assistedFactory = RulesViewModel.Factory::class)
class RulesViewModel
    @AssistedInject
    constructor(
        private val core: RulesCore,
        private val mailbox: MailboxCore,
        @Assisted private val accountId: Long,
    ) : ViewModel() {
        @AssistedFactory
        interface Factory {
            fun create(accountId: Long): RulesViewModel
        }

        private val _state = MutableStateFlow(RulesState())
        val state: StateFlow<RulesState> = _state.asStateFlow()

        /** Results to show in a snackbar: a string resource and a count (or -1), held until shown (#1149). */
        val results = PendingEvents<Pair<Int, Int>>()

        private val _refusedDraft = MutableStateFlow<RuleDraft?>(null)

        /**
         * A draft the core refused (a folder it moves mail to can't take messages, #465, or something it found
         * missing), for the screen to open again with the user's edits. Held here, not in a callback, so it
         * outlives a configuration change and waits while another rule is open (#502).
         */
        val refusedDraft: StateFlow<RuleDraft?> = _refusedDraft.asStateFlow()

        /**
         * Whether the rules screen is showing (#1110 review): a refusal that lands after it has gone is said, but
         * not held, so it never pops up on a later visit.
         */
        private var attached = false

        /** The screen came or went: not on a configuration change, which keeps it ([refusedDraft] waits). */
        fun screenAttached(on: Boolean) {
            attached = on
            if (!on) {
                _refusedDraft.value = null
                // A run asked about, or still being counted, isn't asked again on a later visit (#1369 review).
                counting?.cancel()
                _runConfirm.value = null
            }
        }

        /** The screen has shown [shown]; a newer refusal that landed meanwhile stays (#1110 review). */
        fun refusedDraftShown(shown: RuleDraft) {
            _refusedDraft.compareAndSet(shown, null)
        }

        /**
         * The user opened rule [id] again, or saved it: a refusal of an older edit of it is dropped, so it never
         * reopens over the newer one (#1110 review).
         */
        fun supersede(id: Long?) {
            if (id != null && _refusedDraft.value?.id == id) _refusedDraft.value = null
        }

        private val _runConfirm = MutableStateFlow<RunConfirm?>(null)

        /**
         * A run on the inbox waiting for the user to confirm it (#1369): state, not an event, so the dialog
         * outlives a rotation without counting again.
         */
        val runConfirm: StateFlow<RunConfirm?> = _runConfirm.asStateFlow()

        /** A count for [previewRunOnInbox] is running: a second tap does nothing meanwhile. */
        private var counting: Job? = null

        init {
            viewModelScope.launch { reloadAll() }
            viewModelScope.launch {
                // A folder was removed or renamed (#323): rules may have been turned off, and the
                // folder list for the editor changed. This screen outlives a trip to Manage folders.
                mailbox.events
                    .filter { it is CoreEvent.FolderChanged }
                    .conflate()
                    .collect { reloadAll() }
            }
        }

        /** Re-reads everything; the screen calls it each time it's shown. */
        fun refresh() {
            viewModelScope.launch { reloadAll() }
        }

        private suspend fun reloadAll() {
            val folders =
                try {
                    mailbox.listFolders(accountId)
                } catch (_: SyncFailure) {
                    _state.value.folders
                }
            _state.update { it.copy(folders = folders) }
            reload()
        }

        private suspend fun reload() {
            var loaded = true
            val rules =
                try {
                    core.listRules()
                } catch (_: RulesFailure) {
                    results.post(R.string.rules_failed to -1)
                    loaded = false
                    _state.value.rules
                }
            // Where rules run is extra information: without it, nothing is marked.
            val locations =
                try {
                    core.ruleLocations().associate { it.ruleId to it.runsOn }
                } catch (_: RulesFailure) {
                    emptyMap()
                }
            val notice =
                try {
                    core.serverRulesNotices().firstOrNull { it.accountId == accountId }
                } catch (_: RulesFailure) {
                    null
                }
            // Only rules this account sees: its own and the ones for every account.
            _state.update { s ->
                s.copy(
                    rules =
                        rules.filter {
                            it.rule.accountId == null ||
                                it.rule.accountId == accountId
                        },
                    loading = false,
                    rulesLoaded = s.rulesLoaded || loaded,
                    locations = locations,
                    notice = notice,
                )
            }
        }

        /**
         * Runs [block], then re-reads the rules. [refused] is what to say when the core says `Invalid`, and
         * [onRefused] runs then too. A move into a folder that can't take messages is said as such, and a rule
         * deleted meanwhile too; [onRefused] runs for the first, not the second, whose rule is gone (#502).
         */
        private fun act(
            refused: Int = R.string.rules_failed,
            onRefused: () -> Unit = {},
            block: suspend () -> Unit,
        ) {
            viewModelScope.launch {
                try {
                    block()
                } catch (_: RulesFailure.TargetCantTakeMessages) {
                    onRefused()
                    results.post(R.string.rules_target_refused to -1)
                } catch (_: RulesFailure.RuleGone) {
                    results.post(R.string.rules_gone to -1)
                } catch (_: RulesFailure.Invalid) {
                    onRefused()
                    results.post(refused to -1)
                } catch (_: RulesFailure) {
                    results.post(R.string.rules_failed to -1)
                }
                reload()
            }
        }

        /**
         * Saves [draft]; returns false (nothing saved) when something is missing. A draft the core refuses (a
         * move into a folder that can't take messages, #465, or something it finds missing) becomes
         * [refusedDraft], so the editor can open again with the user's edits. One whose rule was deleted
         * meanwhile says so, with nothing to reopen (#502).
         */
        fun save(draft: RuleDraft): Boolean {
            val input = draft.toInput(accountId) ?: return false
            supersede(draft.id)
            act(refused = R.string.rules_incomplete, onRefused = { if (attached) _refusedDraft.value = draft }) {
                core.saveRule(draft.id, input)
            }
            return true
        }

        fun delete(id: Long) = act { core.deleteRule(id) }

        fun setEnabled(
            id: Long,
            enabled: Boolean,
        ) = act(refused = R.string.rules_enable_no_actions) { core.setRuleEnabled(id, enabled) }

        /** Moves a rule one place up (-1) or down (+1). */
        fun move(
            id: Long,
            by: Int,
        ) {
            val all = _state.value.rules
            val i = all.indexOfFirst { it.id == id }
            if (i < 0) return
            val target = all.getOrNull(i + by) ?: return
            // Positions are across every rule, including other accounts'.
            act {
                val everything = core.listRules()
                core.moveRule(id, everything.indexOfFirst { it.id == target.id })
            }
        }

        /**
         * The user confirmed running the rules on the server instead of its other filter script.
         * A sync of the inbox right after carries it out.
         */
        fun useServerRules() {
            viewModelScope.launch {
                try {
                    core.useServerRules(accountId)
                } catch (_: RulesFailure) {
                    results.post(R.string.rules_failed to -1)
                    return@launch
                }
                reload()
                val inbox = _state.value.folders.firstOrNull { it.role == FolderRole.INBOX } ?: return@launch
                try {
                    mailbox.syncFolder(inbox.id)
                } catch (_: SyncFailure) {
                    // The next sync tries again.
                }
                reload()
            }
        }

        /**
         * "Run on the inbox now" on the rule the editor shows as [draft] (#1369): counts the inbox messages it
         * matches first, and asks ([runConfirm]) before anything moves. With no match it says so and runs nothing.
         * The core runs the saved rule, so a draft with unsaved edits does nothing ([runNowAllowed], #1391).
         */
        fun previewRunOnInbox(draft: RuleDraft) {
            if (counting?.isActive == true || _runConfirm.value != null) return
            val saved = _state.value.rules.firstOrNull { it.id == draft.id }
            if (saved == null || !runNowAllowed(draft, saved, accountId)) return
            val inbox = _state.value.folders.firstOrNull { it.role == FolderRole.INBOX } ?: return
            counting =
                viewModelScope.launch {
                    count(draft, inbox.id)
                }
        }

        // A cancelled count (the screen went, #1369 review) ends at withContext's resume and asks nothing.
        private suspend fun count(
            draft: RuleDraft,
            inboxId: Long,
        ) {
            try {
                // The rule as the core has it now, not the screen's copy, which a sync may have overtaken: the
                // count and the copy kept for the confirm are then of the same rule (#1391 self-review).
                val saved = core.listRules().firstOrNull { it.id == draft.id }
                if (saved == null || !runNowAllowed(draft, saved, accountId)) {
                    results.post(
                        (if (saved == null) R.string.rules_run_gone else R.string.rules_changed_count_again) to -1,
                    )
                    reload()
                    return
                }
                val count = mailbox.countRuleMatches(saved.id, inboxId)
                if (count > 0) {
                    _runConfirm.value = RunConfirm(saved.id, inboxId, saved.rule.name, count, saved.rule)
                } else {
                    results.post(R.string.rules_run_none to -1)
                }
            } catch (_: RulesFailure) {
                results.post(R.string.rules_failed to -1)
            }
        }

        /**
         * The user confirmed the run [runConfirm] asked about: runs the saved rule on the inbox now. [draft] is what
         * the editor shows at the confirm (null once it has closed, which drops its edits): edits made while the
         * count ran aren't saved, so nothing runs and the user is asked to save first (#1391 review). A rule
         * changed since the count (a server-rules sync, another device) isn't the one the user agreed to: nothing
         * runs, and they're asked to open it again (#1391). One deleted meanwhile says so.
         *
         * The check and the run are two core calls, so the check is best-effort: a sync landing between them still
         * runs the newer rule. Closing that gap needs one core call that runs a rule only if it is unchanged.
         */
        fun confirmRun(draft: RuleDraft?) {
            val run = _runConfirm.value ?: return
            _runConfirm.value = null
            viewModelScope.launch {
                try {
                    val saved = core.listRules().firstOrNull { it.id == run.ruleId }
                    val now = saved?.rule
                    // Only the editor of this rule matters: another rule's, or Add's, holds no edits to it.
                    val shown = draft?.takeIf { it.id == run.ruleId }
                    if (now == run.counted && shown != null && !runNowAllowed(shown, saved, accountId)) {
                        val why =
                            if (shown.toInput(accountId) == null) {
                                R.string.rules_run_now_incomplete
                            } else {
                                R.string.rules_edited_nothing_ran
                            }
                        results.post(why to -1)
                        return@launch
                    }
                    if (now != run.counted) {
                        results.post(
                            (if (now == null) R.string.rules_run_gone else R.string.rules_changed_count_again) to -1,
                        )
                        reload()
                        return@launch
                    }
                    val changed = mailbox.runRuleOnExisting(run.ruleId, run.folderId, accountId)
                    results.post(R.plurals.rules_ran to changed)
                } catch (_: RulesFailure) {
                    results.post(R.string.rules_failed to -1)
                }
            }
        }

        /** Cancel, Back or a tap outside the dialog: nothing runs. */
        fun cancelRun() {
            _runConfirm.value = null
        }
    }

/**
 * A run of rule [ruleId] on the inbox ([folderId]) that matches [count] messages, waiting to be confirmed.
 * [counted] is the rule as it was counted, so a confirm after it changed runs nothing (#1391).
 */
data class RunConfirm(
    val ruleId: Long,
    val folderId: Long,
    val ruleName: String,
    val count: Int,
    val counted: RuleInput,
)

/**
 * Whether "Run on the inbox now" may run [draft] (#1391): the core runs the saved rule [saved], so only while the
 * draft, as Save would store it (trimmed, complete), is that same rule. Unsaved edits, an incomplete draft or a
 * rule not saved yet wait for a save.
 */
internal fun runNowAllowed(
    draft: RuleDraft,
    saved: RuleInfo?,
    accountId: Long,
): Boolean {
    if (saved == null || draft.id != saved.id) return false
    // Untouched: the core runs exactly what is shown, even a rule Save couldn't store (a server rule with a blank
    // name, #1391 self-review).
    if (draft == RuleDraft.of(saved)) return true
    val shown = draft.toInput(accountId) ?: return false
    return shown == RuleDraft.of(saved).toInput(accountId)
}

/** Run now is off with no hint yet: the rules are still loading, so whether the rule is there isn't known. */
internal const val RUN_NOW_WAIT = 0

/** The line under a Run now that is off, for tests: it has no semantics of its own (#1391). */
internal const val RUN_NOW_REASON_TAG = "run-now-reason"

/**
 * Why "Run on the inbox now" can't run [draft] (#1391), as a string resource, or null when it can. Until the rules
 * have loaded ([loading]; also after a failed first load), [RUN_NOW_WAIT]: off, with no hint (#1391 review). [openedAs] is the saved rule as the editor
 * opened it (null when unknown): when the saved rule has changed since (a sync, another device), or was deleted,
 * saving the draft would overwrite the newer rule, so the hint says to open it again rather than to save (#1391
 * self-review). A draft Save can't store (a blank field, a Move with no folder, such as one cleared because its
 * folder can't take messages) says to finish the rule, even if nothing was edited (#1391 review).
 */
internal fun runNowBlockedReason(
    draft: RuleDraft,
    saved: RuleInfo?,
    openedAs: RuleDraft?,
    accountId: Long,
    loading: Boolean = false,
): Int? =
    when {
        runNowAllowed(draft, saved, accountId) -> null
        loading -> RUN_NOW_WAIT
        saved == null -> R.string.rules_run_now_deleted
        openedAs != null && openedAs.id == saved.id && RuleDraft.of(saved) != openedAs -> R.string.rules_run_now_reopen
        draft.toInput(accountId) == null -> R.string.rules_run_now_incomplete
        else -> R.string.rules_run_now_save_first
    }

/**
 * The draft to open again after a refused save (#502): [refused], with any virtual move target cleared against
 * the current [folders] (#465), but only while no editor is open ([editing] is null); otherwise null, and it waits.
 */
internal fun refusedToReopen(
    editing: RuleDraft?,
    refused: RuleDraft?,
    folders: List<FolderSummary>,
): RuleDraft? = if (editing == null) refused?.withoutVirtualTargets(folders) else null

/** Asks before running a rule on the inbox (#1369): names the rule, how many messages it matches, and Inbox. */
@Composable
internal fun RunConfirmDialog(
    run: RunConfirm,
    onConfirm: () -> Unit,
    onCancel: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onCancel,
        title = { Text(stringResource(R.string.rules_run_confirm_title)) },
        text = {
            Text(pluralStringResource(R.plurals.rules_run_confirm_body, run.count, isolate(run.ruleName), run.count))
        },
        confirmButton = {
            TextButton(onClick = onConfirm) { Text(stringResource(R.string.rules_run_confirm)) }
        },
        dismissButton = { TextButton(onClick = onCancel) { Text(stringResource(R.string.rules_cancel)) } },
    )
}

/** The rules list (M4-09); [startWith] opens the editor at once (e.g. "Create rule from this message"). */
@Composable
fun RulesScreen(
    accountId: Long,
    onBack: () -> Unit,
    startWith: RuleDraft? = null,
    /** The account the rules belong to, shown in the top bar (#500): its name, or its address. */
    accountName: String? = null,
    viewModel: RulesViewModel =
        hiltViewModel<RulesViewModel, RulesViewModel.Factory>(
            key = "rules-$accountId",
            creationCallback = { factory -> factory.create(accountId) },
        ),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    // Shown again after another screen (such as Manage folders) may have changed rules (#323).
    LaunchedEffect(Unit) { viewModel.refresh() }
    var editing by rememberSaveable { mutableStateOf(startWith) }
    // The saved rule as the editor opened it, to tell a rule changed under the editor from the user's edits (#1391).
    var openedAs by rememberSaveable { mutableStateOf<RuleDraft?>(null) }
    val snackbar = remember { SnackbarHostState() }
    val resources = LocalResources.current
    CollectPending(viewModel.results) { (res, n) ->
        val text =
            if (n >= 0) resources.getQuantityString(res, n, n) else resources.getString(res)
        snackbar.showSnackbar(text)
    }
    // Folders that arrive after the rule was opened (#465 review): a move into one that can't take messages
    // is cleared then too, so the editor never shows "Pick folder" while the draft still holds it.
    LaunchedEffect(state.folders) { editing = editing?.withoutVirtualTargets(state.folders) }
    // A refused save opens the editor again with the user's edits, but never over a rule opened since, or Add:
    // it waits until that editor closes (#502). One left over when the screen goes isn't shown later.
    val refused by viewModel.refusedDraft.collectAsStateWithLifecycle()
    LaunchedEffect(refused, editing == null) {
        val shown = refused ?: return@LaunchedEffect
        val reopen = refusedToReopen(editing, shown, state.folders) ?: return@LaunchedEffect
        editing = reopen
        openedAs = null
        viewModel.refusedDraftShown(shown)
    }
    // Held only while the screen is there; a configuration change (rotation, dark mode, font size) keeps it,
    // since the view model, and the waiting draft, outlive it (#1110 review).
    val activity = LocalActivity.current
    DisposableEffect(viewModel) {
        viewModel.screenAttached(true)
        onDispose { if (activity?.isChangingConfigurations != true) viewModel.screenAttached(false) }
    }
    val runConfirm by viewModel.runConfirm.collectAsStateWithLifecycle()
    runConfirm?.let {
        // The draft as it is now, not as it was at the tap: edits made while the count ran block the run (#1391).
        RunConfirmDialog(it, onConfirm = { viewModel.confirmRun(editing) }, onCancel = viewModel::cancelRun)
    }
    val draft = editing
    if (draft != null) {
        // Back in the editor goes back to the list, as Cancel does, never past it (#859 review).
        BackHandler { editing = null }
        RuleEditor(
            draft = draft,
            folders = state.folders,
            onChange = { editing = it },
            onSave = { d -> if (viewModel.save(d)) editing = null },
            snackbar = snackbar,
            onCancel = { editing = null },
            onDelete =
                draft.id?.let { id ->
                    {
                        viewModel.delete(id)
                        editing = null
                    }
                },
            onRunNow = draft.id?.let { { viewModel.previewRunOnInbox(draft) } },
            runNowBlocked =
                runNowBlockedReason(
                    draft,
                    state.rules.firstOrNull { it.id == draft.id },
                    openedAs,
                    accountId,
                    loading = !state.rulesLoaded,
                ),
        )
        return
    }
    RulesList(
        state = state,
        snackbar = snackbar,
        onBack = onBack,
        onAdd = {
            editing = RuleDraft()
            openedAs = null
        },
        onOpen = {
            viewModel.supersede(it.id)
            openedAs = RuleDraft.of(it)
            editing = RuleDraft.of(it).withoutVirtualTargets(state.folders)
        },
        onEnabled = viewModel::setEnabled,
        onMove = viewModel::move,
        onUseServerRules = viewModel::useServerRules,
        accountName = accountName,
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun RulesList(
    state: RulesState,
    snackbar: SnackbarHostState,
    onBack: () -> Unit,
    onAdd: () -> Unit,
    onOpen: (RuleInfo) -> Unit,
    onEnabled: (Long, Boolean) -> Unit,
    onMove: (Long, Int) -> Unit,
    onUseServerRules: () -> Unit = {},
    accountName: String? = null,
) {
    var confirmSwitch by rememberSaveable { mutableStateOf(false) }
    val notice = state.notice
    if (confirmSwitch && notice != null) {
        AlertDialog(
            onDismissRequest = { confirmSwitch = false },
            title = { Text(stringResource(R.string.rules_switch_title)) },
            text = {
                val body =
                    stringResource(
                        R.string.rules_switch_body,
                        isolate(notice.scriptName),
                        ltrIsolate(notice.accountEmail),
                    )
                Text(body)
            },
            confirmButton = {
                TextButton(onClick = {
                    confirmSwitch = false
                    onUseServerRules()
                }) { Text(stringResource(R.string.rules_switch_confirm)) }
            },
            dismissButton = {
                TextButton(onClick = { confirmSwitch = false }) { Text(stringResource(R.string.rules_cancel)) }
            },
        )
    }
    Scaffold(
        snackbarHost = { SnackbarHost(snackbar) },
        topBar = {
            MailcraneTopBar(
                // The screen's heading for TalkBack (#1106: found by A11yScreensTest).
                title = stringResource(R.string.rules_title),
                // Which account's rules these are (#500): "this account only" rules are saved to it.
                subtitle =
                    accountName?.let {
                        {
                            Text(
                                text = it,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.testTag("rules-account"),
                            )
                        }
                    },
                subtitleStyle = accountName?.let { MaterialTheme.typography.bodySmall },
                navigationIcon = {
                    IconButton(onClick = onBack) {
                        Icon(
                            painterResource(R.drawable.ic_mc_back),
                            contentDescription = stringResource(R.string.settings_back),
                        )
                    }
                },
                actions = { TextButton(onClick = onAdd) { Text(stringResource(R.string.rules_add)) } },
            )
        },
    ) { padding ->
        Column(
            Modifier
                .fillMaxSize()
                .padding(padding)
                .verticalScroll(rememberScrollState(), flingBehavior = tapThroughFling()),
        ) {
            Text(
                text =
                    stringResource(
                        if (state.showsLocations) R.string.rules_explain_server else R.string.rules_explain,
                    ),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(16.dp),
            )
            if (notice != null) {
                ServerRulesNoticeRow(notice = notice, onSwitch = { confirmSwitch = true })
            }
            if (!state.loading && state.rules.isEmpty()) {
                Text(stringResource(R.string.rules_empty), modifier = Modifier.padding(horizontal = 16.dp))
            }
            state.rules.forEachIndexed { index, rule ->
                ListItem(
                    headlineContent = { Text(rule.rule.name) },
                    supportingContent = {
                        val n = rule.rule.conditions.size
                        Column {
                            Text(pluralStringResource(R.plurals.rules_summary, n, n))
                            // Turned off because its folder was removed (#323).
                            rule.missingFolder?.let { folder ->
                                Text(
                                    text = stringResource(R.string.rules_missing_folder, isolate(folder)),
                                    color = MaterialTheme.colorScheme.error,
                                    modifier = Modifier.testTag("rule-missing-folder-${rule.id}"),
                                )
                            }
                            // Saved before #390 with a move into a folder that can't take messages (#465): its
                            // other actions still run; the user picks a real folder.
                            virtualTarget(rule, state.folders)?.let { folder ->
                                Text(
                                    text = stringResource(R.string.rules_virtual_target, isolate(folderName(folder))),
                                    color = MaterialTheme.colorScheme.error,
                                    modifier = Modifier.testTag("rule-virtual-target-${rule.id}"),
                                )
                            }
                            when (state.locations[rule.id]) {
                                RuleRunsOn.SERVER -> Text(stringResource(R.string.rules_on_server))
                                RuleRunsOn.DEVICE -> Text(stringResource(R.string.rules_on_device))
                                RuleRunsOn.UNMARKED, null -> {}
                            }
                        }
                    },
                    trailingContent = {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            // Named after the rule they move, with the arrow left out of what TalkBack reads (#593).
                            val moveUp = moveLabel(rule.rule.name, index + 1, up = true)
                            val moveDown = moveLabel(rule.rule.name, index + 1, up = false)
                            TextButton(
                                onClick = { onMove(rule.id, -1) },
                                enabled = index > 0,
                                modifier = Modifier.semantics { contentDescription = moveUp },
                            ) { Text("↑", Modifier.clearAndSetSemantics {}) }
                            TextButton(
                                onClick = { onMove(rule.id, 1) },
                                enabled = index < state.rules.lastIndex,
                                modifier = Modifier.semantics { contentDescription = moveDown },
                            ) { Text("↓", Modifier.clearAndSetSemantics {}) }
                            // A rule with nothing left to do stays off until it's edited (#323).
                            val canSwitch = rule.rule.enabled || rule.rule.actions.isNotEmpty()
                            // One toggleable element named after its rule, so TalkBack says which rule it turns
                            // on or off (#506); the Switch only draws it. The name sits on the focusable node.
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier =
                                    Modifier
                                        .minimumInteractiveComponentSize()
                                        .toggleable(
                                            value = rule.rule.enabled,
                                            enabled = canSwitch,
                                            role = Role.Switch,
                                            onValueChange = { onEnabled(rule.id, it) },
                                        ).semantics { contentDescription = rule.rule.name }
                                        .testTag("rule-switch-${rule.id}"),
                            ) {
                                Switch(checked = rule.rule.enabled, onCheckedChange = null, enabled = canSwitch)
                            }
                        }
                    },
                    modifier = Modifier.clickable { onOpen(rule) }.testTag("rule-${rule.id}"),
                )
                HorizontalDivider()
            }
        }
    }
}

/** One line: the server runs another filter script, with the explicit switch (M4-23). */
@Composable
private fun ServerRulesNoticeRow(
    notice: ServerRulesNotice,
    onSwitch: () -> Unit,
) {
    Row(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp).testTag("server-rules-notice"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text =
                if (notice.switchRequested) {
                    stringResource(R.string.rules_switch_pending)
                } else {
                    stringResource(R.string.rules_other_script, isolate(notice.scriptName))
                },
            style = MaterialTheme.typography.bodyMedium,
            modifier = Modifier.weight(1f),
        )
        if (!notice.switchRequested) {
            TextButton(onClick = onSwitch) { Text(stringResource(R.string.rules_switch)) }
        }
    }
}

/** The first folder [rule] moves mail into that can't take messages, such as Gmail's Starred (#465). */
internal fun virtualTarget(
    rule: RuleInfo,
    folders: List<FolderSummary>,
): FolderSummary? =
    rule.rule.actions.firstNotNullOfOrNull { action ->
        (action as? RuleActionInfo.Move)?.let { move ->
            folders.firstOrNull { it.id == move.folderId && !it.takesMoves }
        }
    }

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
internal fun RuleEditor(
    draft: RuleDraft,
    folders: List<FolderSummary>,
    onChange: (RuleDraft) -> Unit,
    onSave: (RuleDraft) -> Unit,
    onCancel: () -> Unit,
    onDelete: (() -> Unit)? = null,
    onRunNow: (() -> Unit)? = null,
    // Why Run now is off (a string resource), or null when it's on: the core runs the saved rule (#1391).
    runNowBlocked: Int? = null,
    // The screen's messages, so a save the core refuses, which opens the editor again, is explained here (#482).
    snackbar: SnackbarHostState? = null,
) {
    var tried by rememberSaveable { mutableStateOf(false) }
    Scaffold(
        snackbarHost = { snackbar?.let { SnackbarHost(it) } },
        topBar = {
            MailcraneTopBar(
                // The screen's heading for TalkBack (M6-01, #1048), whole on a line of its own when it doesn't fit
                // beside Cancel and Save (#1379).
                title = stringResource(if (draft.id == null) R.string.rules_new else R.string.rules_edit),
                navigationIcon = { TextButton(onClick = onCancel) { Text(stringResource(R.string.rules_cancel)) } },
                actions = {
                    TextButton(onClick = {
                        tried = true
                        onSave(draft)
                    }) { Text(stringResource(R.string.rules_save)) }
                },
            )
        },
    ) { padding ->
        Column(
            Modifier
                .fillMaxSize()
                .padding(padding)
                .padding(horizontal = 16.dp)
                .verticalScroll(rememberScrollState(), flingBehavior = tapThroughFling()),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            if (tried && draft.toInput(0) == null) {
                Text(stringResource(R.string.rules_incomplete), color = MaterialTheme.colorScheme.error)
            }
            OutlinedTextField(
                value = draft.name,
                onValueChange = { onChange(draft.copy(name = it)) },
                label = { Text(stringResource(R.string.rules_name)) },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
            Text(stringResource(R.string.rules_when), style = MaterialTheme.typography.titleSmall)
            // One choice per line, as every radio list: side by side, the second got only what the first left, and
            // at large text "Any of these" broke letter by letter (#1379).
            Column(Modifier.selectableGroup()) {
                Choice(
                    stringResource(R.string.rules_match_all),
                    draft.matchAll,
                ) { onChange(draft.copy(matchAll = true)) }
                Choice(
                    stringResource(R.string.rules_match_any),
                    !draft.matchAll,
                ) { onChange(draft.copy(matchAll = false)) }
            }
            draft.conditions.forEachIndexed { i, c ->
                // As the Then row: Remove takes its own line rather than squeezing the field's label (#728).
                FlowRow(itemVerticalAlignment = Alignment.CenterVertically) {
                    KindMenu(
                        stringResource(c.kind.label),
                        ConditionKind.entries.map { it to stringResource(it.label) },
                    ) {
                        onChange(draft.copy(conditions = draft.conditions.replace(i, c.copy(kind = it))))
                    }
                    if (c.kind.needsText) {
                        val labelId =
                            if (c.kind == ConditionKind.OLDER_THAN) R.string.rules_days else R.string.rules_contains
                        val fieldLabel = stringResource(labelId)
                        OutlinedTextField(
                            value = c.text,
                            onValueChange = {
                                onChange(
                                    draft.copy(conditions = draft.conditions.replace(i, c.copy(text = it))),
                                )
                            },
                            singleLine = true,
                            label = { Text(fieldLabel) },
                            // An intrinsic width the weight then widens: Material's 280 dp default would make
                            // FlowRow put it on its own line at normal size (#1048 review). It is at least its
                            // label's, so at large text the field takes its own line rather than breaking the
                            // label mid-word ("Cont/ains", #1106 QA), with text in it or not.
                            modifier = Modifier.weight(1f).width(fieldWidthFor(fieldLabel)),
                        )
                    } else {
                        Text("", Modifier.weight(1f))
                    }
                    TextButton(onClick = {
                        onChange(
                            draft.copy(
                                conditions =
                                    draft.conditions.filterIndexed { j, _ ->
                                        j !=
                                            i
                                    },
                            ),
                        )
                    }) {
                        Text(stringResource(R.string.rules_remove))
                    }
                }
            }
            OutlinedButton(
                onClick = { onChange(draft.copy(conditions = draft.conditions + ConditionDraft())) },
                border = outlinedButtonBorder(),
            ) {
                Text(stringResource(R.string.rules_add_condition))
            }
            Text(stringResource(R.string.rules_then), style = MaterialTheme.typography.titleSmall)
            draft.actions.forEachIndexed { i, a ->
                // Remove takes its own line when the row is full, rather than breaking mid-word (#728).
                FlowRow(itemVerticalAlignment = Alignment.CenterVertically) {
                    KindMenu(stringResource(a.kind.label), ActionKind.entries.map { it to stringResource(it.label) }) {
                        onChange(draft.copy(actions = draft.actions.replace(i, a.copy(kind = it))))
                    }
                    if (a.kind == ActionKind.MOVE) {
                        val current =
                            folders.firstOrNull { it.id == a.folderId && it.takesMoves }?.let { folderName(it) }
                        KindMenu(
                            current ?: stringResource(R.string.rules_pick_folder),
                            folders.filter { it.takesMoves }.map {
                                it.id to
                                    folderName(it)
                            },
                        ) {
                            onChange(draft.copy(actions = draft.actions.replace(i, a.copy(folderId = it))))
                        }
                    }
                    Text("", Modifier.weight(1f))
                    TextButton(onClick = {
                        onChange(
                            draft.copy(
                                actions =
                                    draft.actions.filterIndexed {
                                        j,
                                        _,
                                        ->
                                        j != i
                                    },
                            ),
                        )
                    }) {
                        Text(stringResource(R.string.rules_remove))
                    }
                }
            }
            OutlinedButton(
                onClick = { onChange(draft.copy(actions = draft.actions + ActionDraft())) },
                border = outlinedButtonBorder(),
            ) {
                Text(stringResource(R.string.rules_add_action))
            }
            SwitchLine(
                stringResource(R.string.rules_stop),
                draft.stopProcessing,
            ) { onChange(draft.copy(stopProcessing = it)) }
            SwitchLine(stringResource(R.string.rules_this_account), draft.thisAccountOnly) {
                onChange(draft.copy(thisAccountOnly = it))
            }
            SwitchLine(stringResource(R.string.rules_enabled), draft.enabled) { onChange(draft.copy(enabled = it)) }
            onRunNow?.let { run ->
                // RUN_NOW_WAIT: off, with nothing to say yet.
                val reason = runNowBlocked?.takeIf { it != RUN_NOW_WAIT }?.let { stringResource(it) }
                Button(
                    onClick = run,
                    enabled = runNowBlocked == null,
                    // TalkBack says why the button can't be used when it reaches it (#1391).
                    modifier = if (reason == null) Modifier else Modifier.semantics { stateDescription = reason },
                ) { Text(stringResource(R.string.rules_run_now)) }
                if (reason != null) {
                    // Read once, on the button, not again as a line of its own.
                    Text(
                        reason,
                        modifier = Modifier.clearAndSetSemantics { testTag = RUN_NOW_REASON_TAG },
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
            onDelete?.let { TextButton(onClick = it) { Text(stringResource(R.string.rules_delete)) } }
        }
    }
}

private fun <T> List<T>.replace(
    index: Int,
    value: T,
): List<T> = mapIndexed { i, v -> if (i == index) value else v }

@Composable
private fun Choice(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            Modifier
                .fillMaxWidth()
                .selectable(
                    selected = selected,
                    onClick = onClick,
                    role = Role.RadioButton,
                ).heightIn(min = 48.dp) // A 48 dp touch target (M6-01), found once the check ran (#1048).
                .padding(end = 16.dp),
    ) {
        RadioButton(selected = selected, onClick = null)
        // The rest of the line, so a long label wraps between words (#1379).
        Text(label, Modifier.weight(1f))
    }
}

@Composable
private fun SwitchLine(
    label: String,
    checked: Boolean,
    onChange: (Boolean) -> Unit,
) {
    // One toggleable element, so TalkBack reads the label with the switch and a tap on the label toggles it
    // (#593); the Switch only draws it.
    Row(
        Modifier
            .fillMaxWidth()
            .minimumInteractiveComponentSize()
            .toggleable(value = checked, role = Role.Switch, onValueChange = onChange),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(label, Modifier.weight(1f))
        Switch(checked = checked, onCheckedChange = null)
    }
}

/**
 * What TalkBack reads for a rule's move up or down button (#593): "Move <name> up", or the rule's [position] when
 * its name is blank (one saved by an older build or from the server).
 */
@Composable
private fun moveLabel(
    name: String,
    position: Int,
    up: Boolean,
): String =
    if (name.isBlank()) {
        stringResource(if (up) R.string.rules_move_up_position else R.string.rules_move_down_position, position)
    } else {
        stringResource(if (up) R.string.rules_move_up else R.string.rules_move_down, name)
    }

@Composable
private fun <T> KindMenu(
    label: String,
    options: List<Pair<T, String>>,
    onPick: (T) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    Column {
        // Grows with a long folder or action name and wraps it in full, rather than clipping it: two folders that
        // share a long prefix stay told apart (#1050).
        TextButton(onClick = { open = true }, modifier = Modifier.widthIn(min = 150.dp)) { Text(label) }
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            options.forEach { (value, text) ->
                DropdownMenuItem(text = { Text(text) }, onClick = {
                    open = false
                    onPick(value)
                })
            }
        }
    }
}

/** Material's text field pads its label 16 dp each side; 4 dp more covers pixel rounding. */
private val FIELD_LABEL_PADDING = 16.dp
private val FIELD_LABEL_SLACK = 4.dp

/**
 * A condition field's width: 96 dp, or its [label]'s full-size width at the current font size if wider. The same with
 * text in the field: its floating label is smaller, but a field that narrowed as text was typed would still break
 * that label at large text ("Contai/ns", #1106 QA round 2) and move the row under the user's finger.
 */
@Composable
private fun fieldWidthFor(label: String): Dp {
    val measurer = rememberTextMeasurer()
    val style = MaterialTheme.typography.bodyLarge
    val density = LocalDensity.current
    return remember(label, style, density, measurer) {
        val measured =
            measurer
                .measure(label, style, maxLines = 1)
                .size
                .width
        val width = with(density) { measured.toDp() }
        max(96.dp, width + FIELD_LABEL_PADDING * 2 + FIELD_LABEL_SLACK)
    }
}
