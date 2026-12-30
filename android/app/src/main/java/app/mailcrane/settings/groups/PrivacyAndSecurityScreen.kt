package app.mailcrane.settings.groups

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import app.mailcrane.R
import app.mailcrane.settings.OpeningRow
import app.mailcrane.settings.SectionHeading
import app.mailcrane.settings.SettingsScreenId
import app.mailcrane.settings.SwitchRow

/**
 * Privacy and security (#774): links, the senders whose pictures load without asking (#2024, a page through
 * [onOpen]), hiding content outside the app, and App lock.
 */
@Composable
internal fun PrivacyAndSecurityScreen(
    s: GroupSettings,
    sections: GroupSections,
    onOpen: (SettingsScreenId) -> Unit,
    onBack: () -> Unit,
) {
    GroupScaffold(SettingsScreenId.PrivacyAndSecurity.title, onBack) {
        // Every group has a heading, this first one too (#394).
        SectionHeading(R.string.settings_links_header)
        Highlightable(listOf("clean_links")) {
            SwitchRow(
                title = R.string.settings_clean_links,
                summary = R.string.settings_clean_links_summary,
                checked = s.cleanLinks,
                onChange = s.onCleanLinksChange,
            )
        }
        Highlightable(listOf("confirm_links")) {
            SwitchRow(
                title = R.string.settings_confirm_links,
                summary = R.string.settings_confirm_links_summary,
                checked = s.confirmLinks,
                onChange = s.onConfirmLinksChange,
            )
        }
        // Its own heading, not under App lock's (#394, #873 review).
        SectionHeading(R.string.settings_privacy_header)
        // Every account's list, each kept apart (#2024): the page is a view over them, not an app-wide list.
        OpeningRow(
            title = stringResource(SettingsScreenId.TrustedImages.title),
            summary = stringResource(R.string.settings_trusted_images_per_account),
            onClick = { onOpen(SettingsScreenId.TrustedImages) },
            modifier = Modifier.testTag("group-${SettingsScreenId.TrustedImages.name}"),
        )
        Highlightable(listOf("blocked_senders")) {
            OpeningRow(
                title = stringResource(SettingsScreenId.BlockedSenders.title),
                summary = stringResource(R.string.settings_blocked_senders_summary),
                onClick = { onOpen(SettingsScreenId.BlockedSenders) },
                modifier = Modifier.testTag("group-${SettingsScreenId.BlockedSenders.name}"),
            )
        }
        Highlightable(listOf("hide_content_outside_app")) {
            SwitchRow(
                title = R.string.settings_hide_outside,
                summary = R.string.settings_hide_outside_summary,
                checked = s.hideOutside,
                onChange = s.onHideOutsideChange,
            )
        }
        Highlightable(listOf("app_lock_enabled", "app_lock_timeout_seconds", "app_lock_allow_screenshots")) {
            sections.appLock()
        }
    }
}
