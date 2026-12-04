package app.mailcrane.settings.groups

import androidx.compose.runtime.Composable
import app.mailcrane.settings.SettingsScreenId

/**
 * Push wake-ups (#1282), opened from Advanced: UnifiedPush, moved out of Notifications, since most people never
 * need it. Back returns to Advanced.
 */
@Composable
internal fun PushWakeUpsScreen(
    sections: GroupSections,
    onBack: () -> Unit,
) {
    GroupScaffold(SettingsScreenId.PushWakeUps.title, onBack) {
        Highlightable(listOf("unifiedpush.enabled")) { sections.push() }
    }
}
