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
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import app.mailcrane.R
import app.mailcrane.settings.SectionHeading
import app.mailcrane.settings.SettingsScreenId
import app.mailcrane.settings.UNDO_SEND_CHOICES

/** Writing (#774): "Undo send", how long a sent message waits so it can be taken back. */
@Composable
internal fun WritingScreen(
    /** Null until read: no choice is selected and a tap picks nothing (#921). */
    seconds: Int?,
    onChange: (Int) -> Unit,
    onBack: () -> Unit,
) {
    GroupScaffold(SettingsScreenId.Writing.title, onBack) {
        Highlightable(listOf("undo_send_seconds")) {
            Column(Modifier.fillMaxWidth().selectableGroup()) {
                SectionHeading(R.string.settings_undo_send_header)
                for (choice in UNDO_SEND_CHOICES) {
                    ListItem(
                        leadingContent = { RadioButton(selected = seconds == choice, onClick = null) },
                        modifier =
                            Modifier.selectable(
                                selected = seconds == choice,
                                role = Role.RadioButton,
                                onClick = { if (seconds != null) onChange(choice) },
                            ),
                    ) {
                        Text(undoSendLabel(choice))
                    }
                }
            }
        }
    }
}

/** "Off", or "10 seconds". */
@Composable
internal fun undoSendLabel(seconds: Int): String =
    if (seconds == 0) {
        stringResource(R.string.settings_undo_send_off)
    } else {
        pluralStringResource(R.plurals.settings_undo_send_seconds, seconds, seconds)
    }
