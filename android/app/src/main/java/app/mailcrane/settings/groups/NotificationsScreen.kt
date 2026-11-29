package app.mailcrane.settings.groups

import androidx.compose.runtime.Composable
import app.mailcrane.settings.SettingsScreenId

/**
 * Notifications (#774): the notification switches, then UnifiedPush, where the registry (#772 part 1) puts it:
 * it decides how new mail is noticed.
 */
@Composable
internal fun NotificationsScreen(
    sections: GroupSections,
    onBack: () -> Unit,
) {
    GroupScaffold(SettingsScreenId.Notifications.title, onBack) {
        Highlightable(listOf("notifications_enabled", "always_on_sync")) { sections.notifications() }
        Highlightable(listOf("unifiedpush.enabled")) { sections.push() }
    }
}
