package app.mailcrane.settings

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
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

@HiltViewModel
class AdvancedSettingsViewModel
    @Inject
    constructor(
        private val settings: AppSettings,
    ) : ViewModel() {
        /** Null until the settings file is read, so no choice shows before the stored one (#921, #581). */
        val backgroundDownload: StateFlow<BackgroundDownloadSetting?> =
            settings.backgroundDownload.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

        fun setBackgroundDownload(setting: BackgroundDownloadSetting) {
            viewModelScope.launch { settings.setBackgroundDownload(setting) }
        }
    }

/** "Advanced": "Download messages in the background" (M4-25). */
@Composable
fun AdvancedSection(
    /** False on the Advanced screen, whose title already says it (#774). */
    showHeading: Boolean = true,
    viewModel: AdvancedSettingsViewModel = hiltViewModel(),
) {
    val setting by viewModel.backgroundDownload.collectAsStateWithLifecycle()
    AdvancedContent(setting, showHeading, viewModel::setBackgroundDownload)
}

@Composable
fun AdvancedContent(
    /** Null until read: the row shows no value and a tap opens nothing (#921). */
    backgroundDownload: BackgroundDownloadSetting?,
    showHeading: Boolean = true,
    // Last, so callers can pass it as a trailing lambda.
    onBackgroundDownloadChange: (BackgroundDownloadSetting) -> Unit,
) {
    Column(Modifier.fillMaxWidth()) {
        if (showHeading) {
            Text(
                text = stringResource(R.string.settings_advanced_header),
                style = MaterialTheme.typography.titleSmall,
                color = MaterialTheme.colorScheme.primary,
                modifier =
                    Modifier.padding(start = 16.dp, end = 16.dp, top = 24.dp, bottom = 8.dp).semantics { heading() },
            )
        }
        val options =
            BackgroundDownloadSetting.entries.map { ChoiceOption(it, stringResource(backgroundDownloadLabel(it))) }
        // One row (#1281); the long explanation moves into its list, above the choices.
        ChoiceRow(
            title = stringResource(R.string.settings_background_download),
            valueLabel = options.firstOrNull { it.value == backgroundDownload }?.label,
            options = options,
            selected = backgroundDownload,
            onSelect = onBackgroundDownloadChange,
            description = stringResource(R.string.settings_background_download_summary),
        )
    }
}

/** The label of a "Download messages in the background" choice. */
fun backgroundDownloadLabel(setting: BackgroundDownloadSetting): Int =
    when (setting) {
        BackgroundDownloadSetting.WIFI_ONLY -> R.string.settings_background_download_wifi
        BackgroundDownloadSetting.ALWAYS -> R.string.settings_background_download_always
        BackgroundDownloadSetting.NEVER -> R.string.settings_background_download_never
    }
