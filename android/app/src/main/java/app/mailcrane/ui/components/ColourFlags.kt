package app.mailcrane.ui.components

import android.content.res.Resources
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Checkbox
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.ColourFlag
import app.mailcrane.ui.theme.LocalMailcraneExtendedColors

/**
 * The name of a colour flag (#262): the app's own, localised. Only the keyword (`$label1`…) is shared with
 * other clients; Thunderbird doesn't sync its tag names either.
 */
fun colourFlagName(flag: ColourFlag): Int =
    when (flag) {
        ColourFlag.IMPORTANT -> R.string.colour_flag_important
        ColourFlag.WORK -> R.string.colour_flag_work
        ColourFlag.PERSONAL -> R.string.colour_flag_personal
        ColourFlag.TO_DO -> R.string.colour_flag_to_do
        ColourFlag.LATER -> R.string.colour_flag_later
    }

/** What TalkBack says for [flags], e.g. "Work, To do". */
fun colourFlagNames(
    flags: List<ColourFlag>,
    resources: Resources,
): String = flags.joinToString(", ") { resources.getString(colourFlagName(it)) }

/** A colour flag's dot colour, from the generated theme (design/colors.json, 3:1 on every page colour). */
@Composable
fun colourFlagColor(flag: ColourFlag): Color = LocalMailcraneExtendedColors.current.labels[flag.ordinal]

/**
 * A message's colour flags as small dots: at most [max], then "+N". Decorative: the row's description names
 * them, and the sheet shows each with its name, so no colour has to be told apart by hue alone.
 */
@Composable
fun ColourFlagDots(
    flags: List<ColourFlag>,
    modifier: Modifier = Modifier,
    max: Int = 3,
    size: Dp = 8.dp,
) {
    if (flags.isEmpty()) return
    Row(
        modifier.testTag("colour-flags"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        flags.take(max).forEach { Box(Modifier.size(size).background(colourFlagColor(it), CircleShape)) }
        if (flags.size > max) {
            Text(
                stringResource(R.string.colour_flags_more, flags.size - max),
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/**
 * Sets and clears colour flags (#262): each colour with its name and a check, ticked for those in [on]
 * (for a selection, those every selected message has). Ticking calls [onToggle] with the new value.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ColourFlagSheet(
    on: Set<ColourFlag>,
    onToggle: (ColourFlag, Boolean) -> Unit,
    onDismiss: () -> Unit,
) {
    ModalBottomSheet(onDismissRequest = onDismiss, modifier = Modifier.testTag("colour-flag-sheet")) {
        Text(
            stringResource(R.string.colour_flags_title),
            style = MaterialTheme.typography.titleMedium,
            modifier = Modifier.padding(horizontal = 24.dp, vertical = 8.dp).semantics { heading() },
        )
        ColourFlag.entries.forEach { flag ->
            val checked = flag in on
            ListItem(
                leadingContent = { Box(Modifier.size(16.dp).background(colourFlagColor(flag), CircleShape)) },
                headlineContent = { Text(stringResource(colourFlagName(flag))) },
                trailingContent = { Checkbox(checked = checked, onCheckedChange = null) },
                modifier =
                    Modifier.toggleable(value = checked, role = Role.Checkbox) { onToggle(flag, it) },
            )
        }
    }
}
