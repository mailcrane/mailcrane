package app.mailcrane.settings

import androidx.annotation.StringRes
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import javax.inject.Inject

/** Settings → Reading (M4-15): when messages are marked read, and what shows after deleting or moving one. */
@HiltViewModel
class ReadingSettingsViewModel
    @Inject
    constructor(
        private val settings: AppSettings,
    ) : ViewModel() {
        // Each is null until the settings file is read, so no choice shows before the stored one (#921, #581).
        val markReadMode: StateFlow<MarkReadMode?> =
            settings.markReadMode.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

        val afterMoveAction: StateFlow<AfterMoveAction?> =
            settings.afterMoveAction.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

        fun setMarkReadMode(mode: MarkReadMode) {
            viewModelScope.launch { settings.setMarkReadMode(mode) }
        }

        fun setAfterMoveAction(action: AfterMoveAction) {
            viewModelScope.launch { settings.setAfterMoveAction(action) }
        }
    }

@Composable
fun ReadingSection(viewModel: ReadingSettingsViewModel = hiltViewModel()) {
    val markRead by viewModel.markReadMode.collectAsStateWithLifecycle()
    val afterMove by viewModel.afterMoveAction.collectAsStateWithLifecycle()
    ReadingContent(markRead, viewModel::setMarkReadMode, afterMove, viewModel::setAfterMoveAction)
}

@Composable
internal fun ReadingContent(
    /** Null until read, as [afterMove]: the row shows no value and a tap opens nothing (#921). */
    markRead: MarkReadMode?,
    onMarkReadChange: (MarkReadMode) -> Unit,
    afterMove: AfterMoveAction?,
    onAfterMoveChange: (AfterMoveAction) -> Unit,
) {
    ReadingChoice(
        title = R.string.settings_mark_read,
        options = MarkReadMode.entries.map { ChoiceOption(it, markReadLabel(it)) },
        current = markRead,
        onChange = onMarkReadChange,
    )
    ReadingChoice(
        title = R.string.settings_after_move,
        options = AfterMoveAction.entries.map { ChoiceOption(it, stringResource(afterMoveLabel(it))) },
        current = afterMove,
        onChange = onAfterMoveChange,
    )
}

/** One of Reading's choices as a row that opens its list (#1281). */
@Composable
private fun <T> ReadingChoice(
    @StringRes title: Int,
    options: List<ChoiceOption<T>>,
    current: T?,
    onChange: (T) -> Unit,
) {
    ChoiceRow(
        title = stringResource(title),
        valueLabel = options.firstOrNull { it.value == current }?.label,
        options = options,
        selected = current,
        onSelect = onChange,
    )
}

/** The delay comes from [MARK_READ_DELAY_SECONDS], so the label follows it (#372 review, #514). */
@Composable
private fun markReadLabel(mode: MarkReadMode): String =
    when (mode) {
        MarkReadMode.ON_OPEN -> stringResource(R.string.mark_read_on_open)
        MarkReadMode.AFTER_DELAY -> {
            pluralStringResource(R.plurals.mark_read_after_delay, MARK_READ_DELAY_SECONDS, MARK_READ_DELAY_SECONDS)
        }
        MarkReadMode.MANUAL -> stringResource(R.string.mark_read_manual)
    }

private fun afterMoveLabel(action: AfterMoveAction): Int =
    when (action) {
        AfterMoveAction.NEXT -> R.string.after_move_next
        AfterMoveAction.PREVIOUS -> R.string.after_move_previous
        AfterMoveAction.LIST -> R.string.after_move_list
    }
