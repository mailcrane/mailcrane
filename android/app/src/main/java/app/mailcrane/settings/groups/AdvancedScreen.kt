package app.mailcrane.settings.groups

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import app.mailcrane.R
import app.mailcrane.settings.OpeningRow
import app.mailcrane.settings.SettingsScreenId

/**
 * Advanced (#774): background download, the row that opens Push wake-ups (#1282), the one that opens the S/MIME
 * certificates behind the crypto flag (#669), and Debug tools in debug builds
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
        OpeningRow(
            title = stringResource(SettingsScreenId.PushWakeUps.title),
            summary = stringResource(R.string.settings_push_wake_ups_row_summary),
            onClick = { onOpen(SettingsScreenId.PushWakeUps) },
            modifier = Modifier.testTag("group-${SettingsScreenId.PushWakeUps.name}"),
        )
        if (sections.smimeCertificates != null) {
            Highlightable(listOf("smime_certificates")) {
                OpeningRow(
                    title = stringResource(SettingsScreenId.SmimeCertificates.title),
                    summary = stringResource(R.string.smime_certificates_row_summary),
                    onClick = { onOpen(SettingsScreenId.SmimeCertificates) },
                    modifier = Modifier.testTag("group-${SettingsScreenId.SmimeCertificates.name}"),
                )
            }
        }
        if (sections.pgpKeys != null) {
            Highlightable(listOf("pgp_keys")) {
                OpeningRow(
                    title = stringResource(SettingsScreenId.PgpKeys.title),
                    summary = stringResource(R.string.pgp_keys_row_summary),
                    onClick = { onOpen(SettingsScreenId.PgpKeys) },
                    modifier = Modifier.testTag("group-${SettingsScreenId.PgpKeys.name}"),
                )
            }
        }
        sections.debugTools()
    }
}
