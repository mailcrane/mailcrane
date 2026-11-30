package app.mailcrane.settings.groups

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.settings.AppearanceSettings
import app.mailcrane.settings.MailboxDensity
import app.mailcrane.settings.SettingsScreenId
import app.mailcrane.settings.SwitchRow
import app.mailcrane.settings.ThemeMode
import app.mailcrane.ui.theme.dynamicColorAvailable

/** Appearance (#774): theme, wallpaper colours, dark message bodies, density and contact photos. */
@Composable
internal fun AppearanceScreen(
    a: AppearanceSettings,
    onBack: () -> Unit,
) {
    GroupScaffold(SettingsScreenId.Appearance.title, onBack) {
        AppearanceRows(a)
    }
}

@Composable
internal fun AppearanceRows(a: AppearanceSettings) {
    Highlightable(listOf("theme_mode")) {
        // The three theme choices are one labelled group (#394), like Mailbox density below.
        Column(Modifier.fillMaxWidth().selectableGroup()) {
            ChoiceHeading(R.string.settings_theme_label)
            for ((mode, label) in THEME_CHOICES) {
                ListItem(
                    leadingContent = { RadioButton(selected = a.mode == mode, onClick = null) },
                    modifier =
                        Modifier.selectable(
                            selected = a.mode == mode,
                            role = Role.RadioButton,
                            // Null until read: nothing is selected and a tap picks nothing (#921).
                            onClick = { if (a.mode != null) a.onModeChange(mode) },
                        ),
                ) {
                    Text(stringResource(label))
                }
            }
        }
    }
    // Hidden where the system has no wallpaper colours (before Android 12).
    if (dynamicColorAvailable) {
        Highlightable(listOf("dynamic_color")) {
            SwitchRow(
                title = R.string.settings_dynamic_color,
                summary = R.string.settings_dynamic_color_summary,
                checked = a.dynamicColor,
                onChange = a.onDynamicColorChange,
            )
        }
    }
    Highlightable(listOf("dark_message_bodies")) {
        SwitchRow(
            title = R.string.settings_dark_bodies,
            summary = R.string.settings_dark_bodies_summary,
            checked = a.darkMessageBodies,
            onChange = a.onDarkMessageBodiesChange,
        )
    }
    Highlightable(listOf("mailbox_density")) {
        // Mailbox density (M4-24).
        Column(Modifier.fillMaxWidth().selectableGroup()) {
            ChoiceHeading(R.string.settings_density)
            for ((choice, label, summary) in DENSITY_CHOICES) {
                ListItem(
                    leadingContent = { RadioButton(selected = a.density == choice, onClick = null) },
                    supportingContent = { Text(stringResource(summary)) },
                    modifier =
                        Modifier.selectable(
                            selected = a.density == choice,
                            role = Role.RadioButton,
                            onClick = { if (a.density != null) a.onDensityChange(choice) },
                        ),
                ) {
                    Text(stringResource(label))
                }
            }
        }
    }
    Highlightable(listOf("contact_photos")) {
        SwitchRow(
            title = R.string.settings_contact_photos,
            summary = R.string.settings_contact_photos_summary,
            checked = a.contactPhotos,
            onChange = a.onContactPhotosChange,
        )
    }
}

/** The label over a group of radio choices, read by TalkBack as a heading. */
@Composable
internal fun ChoiceHeading(text: Int) {
    Text(
        text = stringResource(text),
        style = MaterialTheme.typography.titleSmall,
        modifier = Modifier.padding(start = 16.dp, end = 16.dp, top = 16.dp, bottom = 4.dp).semantics { heading() },
    )
}

internal val DENSITY_CHOICES =
    listOf(
        Triple(
            MailboxDensity.COMFORTABLE,
            R.string.settings_density_comfortable,
            R.string.settings_density_comfortable_summary,
        ),
        Triple(MailboxDensity.COMPACT, R.string.settings_density_compact, R.string.settings_density_compact_summary),
    )

internal val THEME_CHOICES =
    listOf(
        ThemeMode.SYSTEM to R.string.settings_theme_system,
        ThemeMode.LIGHT to R.string.settings_theme_light,
        ThemeMode.DARK to R.string.settings_theme_dark,
    )
