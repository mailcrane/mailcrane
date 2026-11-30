package app.mailcrane.settings.groups

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.material3.ListItem
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import app.mailcrane.R
import app.mailcrane.settings.SectionHeading
import app.mailcrane.settings.SettingsScreenId
import app.mailcrane.settings.SwipeAction
import app.mailcrane.settings.SwipePreviewSection
import app.mailcrane.settings.SwipeSettings
import app.mailcrane.settings.swipeLabel

/** Swipe actions (#774): the sample row, then what swiping right and left does. */
@Composable
internal fun SwipeActionsScreen(
    swipe: SwipeSettings,
    onBack: () -> Unit,
) {
    GroupScaffold(SettingsScreenId.SwipeActions.title, onBack) {
        SwipePreviewSection(swipe)
        Highlightable(listOf("swipe_right")) {
            SwipeChoices(R.string.settings_swipe_right, swipe.right, swipe.onRightChange)
        }
        Highlightable(listOf("swipe_left")) {
            SwipeChoices(R.string.settings_swipe_left, swipe.left, swipe.onLeftChange)
        }
    }
}

@Composable
private fun SwipeChoices(
    title: Int,
    /** Null until read: no choice is selected and a tap picks nothing (#921). */
    current: SwipeAction?,
    onChange: (SwipeAction) -> Unit,
) {
    Column(Modifier.fillMaxWidth().selectableGroup()) {
        SectionHeading(title)
        for (action in SwipeAction.entries) {
            ListItem(
                leadingContent = { RadioButton(selected = current == action, onClick = null) },
                modifier =
                    Modifier.selectable(
                        selected = current == action,
                        role = Role.RadioButton,
                        onClick = { if (current != null) onChange(action) },
                    ),
            ) {
                Text(stringResource(swipeLabel(action)))
            }
        }
    }
}
