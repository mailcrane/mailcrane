package app.mailcrane.settings.groups

import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.settings.SettingsScreenId

/**
 * Notifications (#774): the notification switches, then a line saying where sound and vibration are: on each
 * account's page, where they're used (#1282). UnifiedPush moved to Advanced › Push wake-ups.
 */
@Composable
internal fun NotificationsScreen(
    sections: GroupSections,
    onBack: () -> Unit,
) {
    GroupScaffold(SettingsScreenId.Notifications.title, onBack) {
        Highlightable(listOf("notifications_enabled", "always_on_sync")) { sections.notifications() }
        Text(
            text = stringResource(R.string.settings_notifications_per_account),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 16.dp).testTag(PER_ACCOUNT_NOTIFICATIONS_TAG),
        )
    }
}

/** The line on Notifications that points to each account's sound and vibration. */
internal const val PER_ACCOUNT_NOTIFICATIONS_TAG = "notifications-per-account"
