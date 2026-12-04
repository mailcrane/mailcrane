package app.mailcrane.settings.groups

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import app.mailcrane.R
import app.mailcrane.settings.ChoiceRow
import app.mailcrane.settings.SettingsScreenId
import app.mailcrane.settings.SwipeAction
import app.mailcrane.settings.SwipePreviewSection
import app.mailcrane.settings.SwipeSettings
import app.mailcrane.settings.swipeLabel
import app.mailcrane.settings.swipeOptions

/** Swipe actions (#774): the sample row, then what swiping right and left does, one choice row each (#1281). */
@Composable
internal fun SwipeActionsScreen(
    swipe: SwipeSettings,
    onBack: () -> Unit,
) {
    GroupScaffold(SettingsScreenId.SwipeActions.title, onBack) {
        SwipePreviewSection(swipe)
        Highlightable(listOf("swipe_right")) {
            SwipeChoice(R.string.settings_swipe_right, swipe.right, swipe.onRightChange)
        }
        Highlightable(listOf("swipe_left")) {
            SwipeChoice(R.string.settings_swipe_left, swipe.left, swipe.onLeftChange)
        }
    }
}

@Composable
private fun SwipeChoice(
    title: Int,
    /** Null until read: the row shows no value and a tap opens nothing (#921). */
    current: SwipeAction?,
    onChange: (SwipeAction) -> Unit,
) {
    ChoiceRow(
        title = stringResource(title),
        valueLabel = current?.let { stringResource(swipeLabel(it)) },
        options = swipeOptions(),
        selected = current,
        onSelect = onChange,
    )
}
