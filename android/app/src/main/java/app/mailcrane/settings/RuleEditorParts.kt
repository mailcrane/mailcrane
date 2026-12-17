package app.mailcrane.settings

import android.content.res.Resources
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExposedDropdownMenu
import androidx.compose.material3.ExposedDropdownMenuAnchorType
import androidx.compose.material3.ExposedDropdownMenuBox
import androidx.compose.material3.ExposedDropdownMenuDefaults
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.RuleField
import app.mailcrane.core.RulePreviewRow
import app.mailcrane.core.RuleValueSuggestion
import app.mailcrane.ui.folders.roleName
import app.mailcrane.ui.folders.takesMoves
import app.mailcrane.ui.messagelist.formatListDate
import app.mailcrane.ui.text.isolate
import java.time.ZonedDateTime
import java.util.Locale

/** How many suggestions a condition field offers (#2333). */
internal const val SUGGESTION_LIMIT = 8

/** Preview rows shown at first, and with "Show all" (#2333). */
internal const val PREVIEW_ROWS = 5
internal const val PREVIEW_ROWS_ALL = 50

/** The Older than choices that fill the field (#2333). */
internal val OLDER_THAN_CHOICES = listOf(7, 30, 90, 365)

/** A condition value longer than this is cut in a made-up rule name. */
private const val NAME_VALUE_MAX = 40

/** The kind of value the core suggests for a condition of [kind], or null for one that takes no suggestions. */
internal fun suggestField(kind: ConditionKind): RuleField? =
    when (kind) {
        ConditionKind.FROM -> RuleField.FROM
        ConditionKind.TO_CC -> RuleField.TO_OR_CC
        ConditionKind.SUBJECT -> RuleField.SUBJECT
        ConditionKind.LIST_ID -> RuleField.LIST_ID
        ConditionKind.HAS_ATTACHMENT, ConditionKind.OLDER_THAN -> null
    }

/** The suggestions for the condition at [index], of [kind], for what it held ([prefix]) when asked (#2333). */
data class RuleSuggestions(
    val index: Int,
    val kind: ConditionKind,
    val prefix: String,
    val values: List<RuleValueSuggestion>,
)

/** What the editor's preview line shows (#2333). */
sealed interface RulePreviewState {
    /** No editor, or the account has no inbox yet: no line. */
    data object Hidden : RulePreviewState

    /** A condition has no text yet. */
    data object Incomplete : RulePreviewState

    data object Checking : RulePreviewState

    /** The core couldn't count: said in the line, never as an error. */
    data object Unavailable : RulePreviewState

    /** [matched] messages in the inbox, the newest of them in [rows]; [all]: "Show all" was asked. */
    data class Ready(
        val matched: Int,
        val rows: List<RulePreviewRow>,
        val all: Boolean,
    ) : RulePreviewState
}

/** [value] on one line, cut at [NAME_VALUE_MAX] characters without splitting a surrogate pair. */
private fun nameValue(value: String): String {
    val line = value.trim().replace(Regex("\\s+"), " ")
    if (line.length <= NAME_VALUE_MAX) return line
    val cut = if (line[NAME_VALUE_MAX - 1].isHighSurrogate()) NAME_VALUE_MAX - 1 else NAME_VALUE_MAX
    return line.take(cut).trimEnd() + "…"
}

/**
 * The name a rule saved with a blank name gets (#2333): "<first condition> → <first action>", such as "From
 * @example.org → Reading", with ", and N more" after the condition when there are more. Empty while the first
 * condition or action is missing, or the condition has no text yet.
 */
internal fun madeUpRuleName(
    draft: RuleDraft,
    folders: List<FolderSummary>,
    res: Resources,
): String {
    val first = draft.conditions.firstOrNull() ?: return ""
    val action = draft.actions.firstOrNull() ?: return ""
    val value = nameValue(first.text)
    if (first.kind.needsText && value.isEmpty()) return ""
    val condition =
        when (first.kind) {
            ConditionKind.FROM -> res.getString(R.string.rule_name_from, value)
            ConditionKind.TO_CC -> res.getString(R.string.rule_name_to_cc, value)
            ConditionKind.SUBJECT -> res.getString(R.string.rule_name_subject, value)
            ConditionKind.HAS_ATTACHMENT -> res.getString(R.string.rule_cond_attachment)
            ConditionKind.LIST_ID -> res.getString(R.string.rule_name_list, value)
            ConditionKind.OLDER_THAN -> {
                val days = value.toIntOrNull() ?: return ""
                res.getQuantityString(R.plurals.rule_name_older, days, days)
            }
        }
    val more = draft.conditions.size - 1
    val conditions = if (more > 0) res.getQuantityString(R.plurals.rule_name_more, more, condition, more) else condition
    val then =
        when (action.kind) {
            ActionKind.MOVE ->
                folders
                    .firstOrNull { it.id == action.folderId && it.takesMoves }
                    ?.let { f -> f.role?.let { res.getString(roleName(it)) } ?: f.displayName }
                    ?: res.getString(R.string.rule_act_move)
            else -> res.getString(action.kind.label)
        }
    return res.getString(R.string.rule_name_format, conditions, then)
}

/** The [part] of a field on screen, in the field's own coordinates, and the field's [height] then (#2375). */
private class OnScreen(
    val part: Rect,
    val height: Float,
)

/** What of [field] the scrolling page shows: its bounds clipped by the page, or null when none of it shows. */
private fun onScreen(field: LayoutCoordinates): OnScreen? {
    if (!field.isAttached) return null
    val clipped = field.boundsInRoot()
    if (clipped.isEmpty) return null
    return OnScreen(clipped.translate(-field.positionInRoot()), field.size.height.toFloat())
}

/** Keeps only the digits of an Older than value: a pasted "30 days" keeps "30" (#2333). */
internal fun daysOnly(text: String): String = text.filter { it in '0'..'9' }.take(5)

/**
 * An outlined dropdown (#1316): the current [value] with a chevron, read by TalkBack as a dropdown list with its
 * label and value. A long value wraps in full rather than being cut (#1050).
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun <T> DropdownField(
    label: String,
    value: String,
    options: List<Pair<T, String>>,
    onPick: (T) -> Unit,
    modifier: Modifier = Modifier,
) {
    var open by remember { mutableStateOf(false) }
    ExposedDropdownMenuBox(expanded = open, onExpandedChange = { open = it }, modifier = modifier) {
        OutlinedTextField(
            value = value,
            onValueChange = {},
            readOnly = true,
            label = { Text(label) },
            trailingIcon = { ExposedDropdownMenuDefaults.TrailingIcon(expanded = open) },
            modifier =
                Modifier
                    .fillMaxWidth()
                    .menuAnchor(ExposedDropdownMenuAnchorType.PrimaryNotEditable)
                    .semantics { role = Role.DropdownList },
        )
        ExposedDropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            options.forEach { (option, text) ->
                DropdownMenuItem(
                    text = { Text(text) },
                    onClick = {
                        open = false
                        onPick(option)
                    },
                    modifier = Modifier.heightIn(min = 48.dp),
                )
            }
        }
    }
}

/**
 * A text condition's value (#2333): a field that offers [suggestions] from stored mail in a menu under it, opening
 * when it gets focus and narrowing as the user types ([onAsk] asks for them). Picking one fills the field. With no
 * suggestions the menu stays shut and it is a plain text field. Older than takes digits only, with chips for common
 * choices.
 */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
internal fun ConditionValueField(
    condition: ConditionDraft,
    suggestions: List<RuleValueSuggestion>,
    onText: (String) -> Unit,
    onAsk: (String) -> Unit,
    modifier: Modifier = Modifier,
    focusRequester: FocusRequester? = null,
) {
    val olderThan = condition.kind == ConditionKind.OLDER_THAN
    val label = stringResource(if (olderThan) R.string.rules_days else R.string.rules_contains)
    // Shut by a rotation (not saved), and while the field has nothing to offer.
    var open by remember { mutableStateOf(false) }
    // What's typed can change the page above the field: the first letter brings the "Saved as" line under the name
    // (#2375). The page then grows over the field, and focus scrolled it above the keyboard only once. So each letter
    // notes the part of the field on screen, and once the new layout is in, brings that part back into view: the page
    // scrolls by what grew above, and not at all when nothing did. Not the bottom edge alone: at large text in
    // landscape a 4-line value is taller than the room above the keyboard, and aligning its bottom hid the line being
    // typed on when that was the first (#2375 review). When the bottom edge was on screen it stays there, so a value
    // that wraps onto a new line, or the whole field when it fits, stays above the keyboard.
    val inView = remember { BringIntoViewRequester() }
    var place by remember { mutableStateOf<LayoutCoordinates?>(null) }
    var seen by remember { mutableStateOf<OnScreen?>(null) }
    LaunchedEffect(condition.text) {
        val before = seen ?: return@LaunchedEffect
        seen = null
        withFrameNanos {}
        val field = place?.takeIf { it.isAttached } ?: return@LaunchedEffect
        val height = field.size.height.toFloat()
        val part = before.part
        inView.bringIntoView(
            // Within a pixel: the clipped bounds are floats.
            if (part.bottom >= before.height - 1f) {
                Rect(part.left, (height - part.height).coerceAtLeast(0f), part.right, height)
            } else {
                part
            },
        )
    }
    val showing = open && suggestions.isNotEmpty() && !olderThan
    val announce =
        if (showing) {
            pluralStringResource(
                R.plurals.rules_suggestions_shown,
                suggestions.size,
                suggestions.size,
            )
        } else {
            null
        }
    // The field; [anchor] ties the suggestions menu to it. Older than has no menu, so it isn't announced as a
    // dropdown list.
    val field: @Composable (Modifier) -> Unit = { anchor ->
        OutlinedTextField(
            value = condition.text,
            onValueChange = { typed ->
                // A value is one line: a pasted line break would never match.
                val text = if (olderThan) daysOnly(typed) else typed.replace(Regex("[\\r\\n]+"), " ")
                if (text != condition.text) seen = place?.let(::onScreen)
                open = true
                onText(text)
                if (!olderThan) onAsk(text)
            },
            label = { Text(label) },
            // A long value wraps in the field rather than scrolling out of sight.
            maxLines = 4,
            keyboardOptions =
                KeyboardOptions(
                    keyboardType =
                        when (condition.kind) {
                            ConditionKind.FROM, ConditionKind.TO_CC -> KeyboardType.Email
                            ConditionKind.OLDER_THAN -> KeyboardType.Number
                            else -> KeyboardType.Text
                        },
                    imeAction = ImeAction.Done,
                ),
            modifier =
                Modifier
                    .fillMaxWidth()
                    .then(focusRequester?.let { Modifier.focusRequester(it) } ?: Modifier)
                    .onPlaced { place = it }
                    .bringIntoViewRequester(inView)
                    .onFocusChanged { focus ->
                        if (focus.isFocused && !olderThan) {
                            open = true
                            onAsk(condition.text)
                        } else if (!focus.isFocused) {
                            open = false
                        }
                    }.then(anchor)
                    .semantics { announce?.let { stateDescription = it } }
                    .testTag("rule-condition-value"),
        )
    }
    Column(modifier) {
        if (olderThan) {
            field(Modifier)
        } else {
            ExposedDropdownMenuBox(expanded = showing, onExpandedChange = { open = it }) {
                field(Modifier.menuAnchor(ExposedDropdownMenuAnchorType.PrimaryEditable))
                ExposedDropdownMenu(expanded = showing, onDismissRequest = { open = false }) {
                    suggestions.forEach { s ->
                        val detail =
                            when {
                                s.detail.isNotBlank() && s.messages > 0u ->
                                    pluralStringResource(
                                        R.plurals.rules_suggestion_detail,
                                        s.messages.toCount(),
                                        isolate(s.detail),
                                        s.messages.toCount(),
                                    )
                                s.detail.isNotBlank() -> isolate(s.detail)
                                s.messages > 0u ->
                                    pluralStringResource(
                                        R.plurals.rules_suggestion_count,
                                        s.messages.toCount(),
                                        s.messages.toCount(),
                                    )
                                else -> null
                            }
                        DropdownMenuItem(
                            text = {
                                Column(Modifier.padding(vertical = 4.dp)) {
                                    // Text from mail: isolated, so an RTL value can't reorder what's around it; one line
                                    // in the menu (the field shows it whole once picked).
                                    Text(isolate(s.shown), maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    detail?.let {
                                        Text(
                                            it,
                                            style = MaterialTheme.typography.bodySmall,
                                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                                        )
                                    }
                                }
                            },
                            onClick = {
                                open = false
                                onText(s.value)
                            },
                            modifier = Modifier.heightIn(min = 48.dp).testTag("rule-suggestion"),
                        )
                    }
                }
            }
        }
        if (olderThan) {
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OLDER_THAN_CHOICES.forEach { days ->
                    FilterChip(
                        selected = condition.text == days.toString(),
                        onClick = { onText(days.toString()) },
                        label = { Text(pluralStringResource(R.plurals.rules_days_choice, days, days)) },
                        modifier = Modifier.heightIn(min = 48.dp),
                    )
                }
            }
        }
    }
}

private fun UInt.toCount(): Int = coerceAtMost(Int.MAX_VALUE.toUInt()).toInt()

/** The preview tag, for tests. */
internal const val RULE_PREVIEW_TAG = "rule-preview"

/** The previous count's rows while a new one is checked (#2357), for tests. */
internal const val RULE_PREVIEW_STALE_TAG = "rule-preview-stale"

/**
 * What the rule's conditions match now in the inbox (#2333): a count, the newest rows, and "Show all". Rows only
 * show; tapping one does nothing, so an unsaved draft is never left. [accountName] is set for a rule for every
 * account, whose count is still this account's inbox only, and the line says so.
 */
@Composable
internal fun RulePreviewSection(
    preview: RulePreviewState,
    accountName: String?,
    onShowAll: () -> Unit,
) {
    // The last count's rows, kept while the next one is checked so the section doesn't collapse to one line and the
    // page jump under the user (#2357). Dropped by any state with no count, so they never outlive their answer.
    val last = remember { LastPreview() }
    val stale = if (preview == RulePreviewState.Checking) last.ready else null
    SideEffect {
        last.ready =
            when (preview) {
                is RulePreviewState.Ready -> preview
                RulePreviewState.Checking -> last.ready
                else -> null
            }
    }
    val line =
        when (preview) {
            RulePreviewState.Hidden -> return
            RulePreviewState.Incomplete -> stringResource(R.string.rules_preview_incomplete)
            RulePreviewState.Checking -> stringResource(R.string.rules_preview_checking)
            RulePreviewState.Unavailable -> stringResource(R.string.rules_preview_unavailable)
            is RulePreviewState.Ready ->
                when {
                    preview.matched == 0 && accountName != null ->
                        stringResource(R.string.rules_preview_none_account, isolate(accountName))
                    preview.matched == 0 -> stringResource(R.string.rules_preview_none)
                    accountName != null ->
                        pluralStringResource(
                            R.plurals.rules_preview_count_account,
                            preview.matched,
                            preview.matched,
                            isolate(accountName),
                        )
                    else -> pluralStringResource(R.plurals.rules_preview_count, preview.matched, preview.matched)
                }
        }
    Column(Modifier.fillMaxWidth().testTag(RULE_PREVIEW_TAG)) {
        Text(
            line,
            style = MaterialTheme.typography.bodyMedium,
            fontWeight = FontWeight.SemiBold,
            // Said by TalkBack when the count changes as the conditions are edited.
            modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
        )
        val shown = (preview as? RulePreviewState.Ready) ?: stale
        if (shown != null) {
            val locale = LocalConfiguration.current.locales[0]
            val now = remember { ZonedDateTime.now() }
            // Stale rows are dimmed under the checking line, so the old answer isn't read as the new one; the count
            // itself isn't shown until it's known. TalkBack skips them (self-review): dimming says nothing to it.
            val rowsModifier =
                if (stale != null) {
                    Modifier.alpha(STALE_ALPHA).clearAndSetSemantics { testTag = RULE_PREVIEW_STALE_TAG }
                } else {
                    Modifier
                }
            Column(rowsModifier) { PreviewRows(shown, locale, now, enabled = stale == null, onShowAll = onShowAll) }
        }
    }
}

/** Holds the last [RulePreviewState.Ready] across recompositions, written after each one (not snapshot state). */
private class LastPreview {
    var ready: RulePreviewState.Ready? = null
}

/** How dim the last count's rows are while the next is checked. */
private const val STALE_ALPHA = 0.38f

@Composable
private fun PreviewRows(
    preview: RulePreviewState.Ready,
    locale: Locale,
    now: ZonedDateTime,
    enabled: Boolean,
    onShowAll: () -> Unit,
) {
    preview.rows.forEach { row ->
        // Not clickable: opening a message would leave the unsaved draft.
        Column(Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(vertical = 4.dp)) {
            val date = formatListDate(row.date, now, locale)
            Text(
                if (date.isEmpty()) isolate(row.from) else "${isolate(row.from)} · $date",
                style = MaterialTheme.typography.bodyMedium,
            )
            Text(
                isolate(row.subject),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
    if (!preview.all && preview.matched > preview.rows.size) {
        // Kept while stale so the height holds, but off: it would show all of an old answer.
        TextButton(onClick = onShowAll, enabled = enabled) {
            Text(stringResource(R.string.rules_preview_show_all))
        }
    }
}
