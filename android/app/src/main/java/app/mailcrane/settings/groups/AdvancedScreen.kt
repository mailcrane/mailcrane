package app.mailcrane.settings.groups

import androidx.compose.foundation.clickable
import androidx.compose.material3.ListItem
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import app.mailcrane.R
import app.mailcrane.settings.SettingsScreenId

/**
 * Advanced (#774): background download, the row that opens Push wake-ups (#1282), and Debug tools in debug builds
 * only (the section hides itself in release). No Storage row yet: nothing reports the store's size cheaply.
 */
@Composable
internal fun AdvancedScreen(
    sections: GroupSections,
    onOpen: (SettingsScreenId) -> Unit,
    onBack: () -> Unit,
) {
    GroupScaffold(SettingsScreenId.Advanced.title, onBack) {
        Highlightable(listOf("background_download")) { sections.advanced() }
        ListItem(
            headlineContent = { Text(stringResource(SettingsScreenId.PushWakeUps.title)) },
            supportingContent = { Text(stringResource(R.string.settings_push_wake_ups_row_summary)) },
            modifier =
                Modifier
                    .clickable { onOpen(SettingsScreenId.PushWakeUps) }
                    .testTag("group-${SettingsScreenId.PushWakeUps.name}"),
        )
        sections.debugTools()
    }
}
