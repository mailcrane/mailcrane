package app.mailcrane.settings.groups

import androidx.compose.runtime.Composable
import app.mailcrane.R
import app.mailcrane.settings.AppearanceSettings
import app.mailcrane.settings.SettingsScreenId
import app.mailcrane.settings.SwitchRow

/** Inbox and reading (#774): conversations, mark as read, after moving, and the view the app opens on. */
@Composable
internal fun InboxAndReadingScreen(
    a: AppearanceSettings,
    sections: GroupSections,
    onBack: () -> Unit,
) {
    GroupScaffold(SettingsScreenId.InboxAndReading.title, onBack) {
        Highlightable(listOf("group_by_conversation")) {
            SwitchRow(
                title = R.string.settings_group_threads,
                summary = R.string.settings_group_threads_summary,
                checked = a.groupByConversation,
                onChange = a.onGroupByConversationChange,
            )
        }
        Highlightable(listOf("mark_read_mode", "after_move_action")) { sections.reading() }
        sections.startView?.let { startView -> Highlightable(listOf("start_view")) { startView() } }
    }
}
