package app.mailcrane.settings.groups

import androidx.compose.runtime.Composable
import app.mailcrane.settings.SettingsScreenId

/**
 * Advanced (#774): background download, and Debug tools in debug builds only (the section hides itself in
 * release). No Storage row yet: nothing reports the store's size cheaply.
 */
@Composable
internal fun AdvancedScreen(
    sections: GroupSections,
    onBack: () -> Unit,
) {
    GroupScaffold(SettingsScreenId.Advanced.title, onBack) {
        Highlightable(listOf("background_download")) { sections.advanced() }
        sections.debugTools()
    }
}
