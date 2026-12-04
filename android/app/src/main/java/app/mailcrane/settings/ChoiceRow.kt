package app.mailcrane.settings

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.ui.components.tapThroughFling

/** The tag of every [ChoiceRow], for tests. */
internal const val CHOICE_ROW_TAG = "choice-row"

/**
 * One choice of a [ChoiceRow]: its [label], an optional [summary] line under it in the list, and an optional
 * [graphic] beside it (an account colour's dot). The label names the choice on its own: a graphic is never the
 * only way to tell choices apart (P8).
 */
internal data class ChoiceOption<T>(
    val value: T,
    val label: String,
    val summary: String? = null,
    val graphic: (@Composable () -> Unit)? = null,
)

/**
 * A multiple-choice setting as one row (#1281): its [title], and the current value's [valueLabel] under it. A tap
 * opens a [ChoiceDialog] with the [options], the one equal to [selected] chosen; picking one calls [onSelect] and
 * closes it, as Android's settings pattern puts a single choice in a dialog.
 *
 * [selected] is null until the setting is read: the row then shows no value and a tap opens nothing, so no default
 * reads as the user's (#921), as `LoadingSwitch` does for switches. The row stays at full colour meanwhile, so it
 * doesn't flash grey on every visit (#684 review). [valueLabel] is the caller's: a stored value that isn't one of
 * the [options] shows the label the caller maps it to, and the list then shows nothing chosen. The dialog stays open
 * across a rotation. TalkBack reads "<title>, <value>", then "double-tap to open the list".
 */
@Composable
internal fun <T> ChoiceRow(
    title: String,
    valueLabel: String?,
    options: List<ChoiceOption<T>>,
    selected: T?,
    onSelect: (T) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    /** Shown in the dialog above the choices: help that is too long for the row. */
    description: String? = null,
) {
    var open by rememberSaveable { mutableStateOf(false) }
    val read = selected != null
    val graphic = options.firstOrNull { it.value == selected }?.graphic
    ListItem(
        supportingContent =
            if (read && valueLabel != null) {
                {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        if (graphic != null) {
                            graphic()
                            Spacer(Modifier.width(8.dp))
                        }
                        Text(valueLabel, Modifier.weight(1f, fill = false))
                    }
                }
            } else {
                null
            },
        modifier =
            modifier
                .testTag(CHOICE_ROW_TAG)
                // One element for TalkBack even before it's read, when it isn't clickable yet.
                .semantics(mergeDescendants = true) {}
                .then(
                    if (read) {
                        Modifier.clickable(
                            enabled = enabled,
                            onClickLabel = stringResource(R.string.settings_choice_open),
                            onClick = { open = true },
                        )
                    } else {
                        Modifier
                    },
                ).then(if (enabled) Modifier else Modifier.alpha(DISABLED_ALPHA)),
    ) {
        Text(title)
    }
    // A list open when the row is disabled closes for good, so it doesn't come back by itself once enabled.
    LaunchedEffect(enabled) { if (!enabled) open = false }
    if (open && read && enabled) {
        ChoiceDialog(
            title = title,
            options = options,
            selected = selected,
            onSelect = {
                open = false
                onSelect(it)
            },
            onDismiss = { open = false },
            description = description,
        )
    }
}

/**
 * The list of a single-choice setting: its [options] as radio buttons in one group, the one equal to [selected]
 * chosen. Picking one calls [onSelect] (the caller closes the dialog); Cancel and Back call [onDismiss] and change
 * nothing. The list scrolls, so long choices fit in landscape and at large text sizes (#594 review).
 */
@Composable
internal fun <T> ChoiceDialog(
    title: String,
    options: List<ChoiceOption<T>>,
    selected: T?,
    onSelect: (T) -> Unit,
    onDismiss: () -> Unit,
    description: String? = null,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(title) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState(), flingBehavior = tapThroughFling())) {
                if (description != null) {
                    Text(
                        text = description,
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(bottom = 8.dp),
                    )
                }
                Column(Modifier.selectableGroup()) {
                    for (option in options) {
                        val chosen = option.value == selected
                        ListItem(
                            leadingContent = {
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    RadioButton(selected = chosen, onClick = null)
                                    option.graphic?.let {
                                        Spacer(Modifier.width(12.dp))
                                        it()
                                    }
                                }
                            },
                            supportingContent = option.summary?.let { { Text(it) } },
                            colors = ListItemDefaults.colors(containerColor = Color.Transparent),
                            modifier =
                                Modifier.selectable(
                                    selected = chosen,
                                    role = Role.RadioButton,
                                    onClick = { onSelect(option.value) },
                                ),
                        ) {
                            Text(option.label)
                        }
                    }
                }
            }
        },
        confirmButton = {},
        dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.settings_choice_cancel)) } },
    )
}

/** Material's opacity for disabled content. */
private const val DISABLED_ALPHA = 0.38f
