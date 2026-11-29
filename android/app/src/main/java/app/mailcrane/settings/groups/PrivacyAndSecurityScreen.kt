package app.mailcrane.settings.groups

import androidx.compose.runtime.Composable
import app.mailcrane.R
import app.mailcrane.settings.SectionHeading
import app.mailcrane.settings.SettingsScreenId
import app.mailcrane.settings.SwitchRow

/** Privacy and security (#774): links, hiding content outside the app, and App lock. */
@Composable
internal fun PrivacyAndSecurityScreen(
    s: GroupSettings,
    sections: GroupSections,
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
