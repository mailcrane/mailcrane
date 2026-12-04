package app.mailcrane.settings.groups

import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import app.mailcrane.R
import app.mailcrane.settings.AppearanceSettings
import app.mailcrane.settings.ChoiceOption
import app.mailcrane.settings.ChoiceRow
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
        val options = THEME_CHOICES.map { (mode, label) -> ChoiceOption(mode, stringResource(label)) }
        // Null until read: the row shows no value and a tap opens nothing (#921).
        ChoiceRow(
            title = stringResource(R.string.settings_theme_label),
            valueLabel = options.firstOrNull { it.value == a.mode }?.label,
            options = options,
            selected = a.mode,
            onSelect = a.onModeChange,
        )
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
        // Mailbox density (M4-24); each choice says what it shows in the list.
        val options =
            DENSITY_CHOICES.map { (choice, label, summary) ->
                ChoiceOption(choice, stringResource(label), stringResource(summary))
            }
        ChoiceRow(
            title = stringResource(R.string.settings_density),
            valueLabel = options.firstOrNull { it.value == a.density }?.label,
            options = options,
            selected = a.density,
            onSelect = a.onDensityChange,
        )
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
