package app.mailcrane.settings.groups

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import app.mailcrane.R
import app.mailcrane.settings.ChoiceOption
import app.mailcrane.settings.ChoiceRow
import app.mailcrane.settings.SettingsScreenId
import app.mailcrane.settings.UNDO_SEND_CHOICES

/** Writing (#774): "Undo send", how long a sent message waits so it can be taken back, as one choice row (#1281). */
@Composable
internal fun WritingScreen(
    /** Null until read: the row shows no value and a tap opens nothing (#921). */
    seconds: Int?,
    onChange: (Int) -> Unit,
    onBack: () -> Unit,
) {
    GroupScaffold(SettingsScreenId.Writing.title, onBack) {
        Highlightable(listOf("undo_send_seconds")) {
            ChoiceRow(
                title = stringResource(R.string.settings_undo_send_header),
                valueLabel = seconds?.let { undoSendLabel(it) },
                options = UNDO_SEND_CHOICES.map { ChoiceOption(it, undoSendLabel(it)) },
                selected = seconds,
                onSelect = onChange,
            )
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
