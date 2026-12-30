package app.mailcrane.settings.groups

import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.settings.AppearanceSettings
import app.mailcrane.settings.DEFAULT_UNDO_SEND_SECONDS
import app.mailcrane.settings.SettingsList
import app.mailcrane.settings.SettingsScreenId
import app.mailcrane.settings.SwipeSettings
import app.mailcrane.ui.components.MailcraneTopBar
import kotlinx.coroutines.withTimeoutOrNull

/**
 * The registry key ([app.mailcrane.settings.settingsRegistry]) Search opened this group for, so that row is shown
 * and highlighted for a second. `SettingsGroupsTest` checks every app-wide key is on its registry screen, and only
 * there.
 */
internal val LocalSettingsHighlight = staticCompositionLocalOf<String?> { null }

/** How long a row Search opened stays highlighted, kept in view while the screen settles. */
private const val SETTLE_MILLIS = 1_000L

/** The group screen's scroll, so a highlighted row can follow the content as it grows. */
internal val LocalGroupScroll = staticCompositionLocalOf<ScrollState?> { null }

/**
 * Wraps the rows for [keys]: when Search opened this screen for one of them, it scrolls into view and is
 * highlighted for a second (#774). Rows inside a shared section (Reading, App lock) are highlighted as that section.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun Highlightable(
    keys: List<String>,
    content: @Composable ColumnScope.() -> Unit,
) {
    val target = LocalSettingsHighlight.current
    val opened = target != null && target in keys
    val requester = remember { BringIntoViewRequester() }
    var lit by remember(opened) { mutableStateOf(opened) }
    val scroll = LocalGroupScroll.current
    LaunchedEffect(opened) {
        if (opened) {
            // Sections above start from their defaults and grow when their settings load (App lock expanding):
            // bring the row back into view whenever the content grows, while it's lit (#873 review).
            withTimeoutOrNull(SETTLE_MILLIS) {
                snapshotFlow { scroll?.maxValue }.collect { requester.bringIntoView() }
            }
            lit = false
        }
    }
    val tint by animateColorAsState(
        if (lit) MaterialTheme.colorScheme.primary.copy(alpha = 0.16f) else Color.Transparent,
        label = "settings-highlight",
    )
    Box(
        Modifier
            .fillMaxWidth()
            .bringIntoViewRequester(requester)
            .drawWithContent {
                drawContent()
                drawRect(tint)
            }.then(if (opened) Modifier.testTag("settings-highlight") else Modifier),
    ) {
        Column(Modifier.fillMaxWidth(), content = content)
    }
}

/** A group's screen: its title, Back, and its rows scrolling under them. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun GroupScaffold(
    title: Int,
    onBack: () -> Unit,
    content: @Composable ColumnScope.() -> Unit,
) {
    Scaffold(
        topBar = {
            MailcraneTopBar(
                // The screen's first heading for TalkBack (#394).
                title = stringResource(title),
                navigationIcon = {
                    IconButton(onClick = onBack) {
                        Icon(
                            painter = painterResource(R.drawable.ic_mc_back),
                            contentDescription = stringResource(R.string.settings_back),
                        )
                    }
                },
            )
        },
    ) { padding ->
        val scroll = rememberScrollState()
        CompositionLocalProvider(LocalGroupScroll provides scroll) {
            // As wide as the top level's, centred on a wide screen (#1283).
            SettingsList(padding, scroll, content = content)
        }
    }
}

/**
 * The app-wide settings the group screens show and change. The caller passes null for a value not yet read: its
 * row then shows no value and ignores a tap, so no default reads as the user's setting (#921, #581).
 */
data class GroupSettings(
    val appearance: AppearanceSettings = AppearanceSettings(),
    val swipe: SwipeSettings = SwipeSettings(),
    val undoSendSeconds: Int? = DEFAULT_UNDO_SEND_SECONDS,
    val onUndoSendChange: (Int) -> Unit = {},
    /** "Remind me about forgotten attachments" (#3019). */
    val attachmentReminder: Boolean? = true,
    val onAttachmentReminderChange: (Boolean) -> Unit = {},
    val cleanLinks: Boolean? = true,
    val onCleanLinksChange: (Boolean) -> Unit = {},
    val confirmLinks: Boolean? = true,
    val onConfirmLinksChange: (Boolean) -> Unit = {},
    val hideOutside: Boolean? = false,
    val onHideOutsideChange: (Boolean) -> Unit = {},
)

/**
 * The sections that read their own settings (through Hilt): the screen passes the real ones, tests stand-ins.
 * [startView] is null when there's no account to start on. [accounts] are the saved accounts, as the top level
 * lists them: Notifications shows a row for each (#1503).
 */
data class GroupSections(
    val accounts: List<AccountSummary> = emptyList(),
    val reading: @Composable () -> Unit = {},
    val startView: (@Composable () -> Unit)? = null,
    val notifications: @Composable () -> Unit = {},
    val push: @Composable () -> Unit = {},
    val appLock: @Composable () -> Unit = {},
    val advanced: @Composable () -> Unit = {},
    val debugTools: @Composable () -> Unit = {},
    /** The trusted picture senders' page for every account (#2024), with its Back. */
    val trustedImages: @Composable (onBack: () -> Unit) -> Unit = {},
    /** The blocked senders' page for every account (#3025), with its Back. */
    val blockedSenders: @Composable (onBack: () -> Unit) -> Unit = {},
    /**
     * The own S/MIME certificates' screen (#669), with its Back: null while the crypto flag is off, so Advanced shows
     * no row and the screen can't be reached.
     */
    val smimeCertificates: (@Composable (onBack: () -> Unit) -> Unit)? = null,
    /** The OpenPGP keys' screen (#529), with its Back: null while the crypto flag is off, as [smimeCertificates]. */
    val pgpKeys: (@Composable (onBack: () -> Unit) -> Unit)? = null,
)

/**
 * The screen of group [screen], or of a screen a group opens (Push wake-ups, the trusted picture senders, through
 * [onOpen]); Top, About and
 * Account aren't groups and show nothing here.
 */
@Composable
fun SettingsGroupScreen(
    screen: SettingsScreenId,
    settings: GroupSettings,
    sections: GroupSections,
    onBack: () -> Unit,
    onOpen: (SettingsScreenId) -> Unit = {},
) {
    when (screen) {
        SettingsScreenId.General ->
            GeneralScreen(
                settings.appearance,
                settings.swipe,
                settings.undoSendSeconds,
                settings.onUndoSendChange,
                settings.attachmentReminder,
                settings.onAttachmentReminderChange,
                sections,
                onBack,
            )
        SettingsScreenId.Notifications -> NotificationsScreen(sections, onBack)
        SettingsScreenId.Appearance -> AppearanceScreen(settings.appearance, onBack)
        SettingsScreenId.PrivacyAndSecurity -> PrivacyAndSecurityScreen(settings, sections, onOpen, onBack)
        SettingsScreenId.Advanced -> AdvancedScreen(sections, onOpen, onBack)
        SettingsScreenId.PushWakeUps -> PushWakeUpsScreen(sections, onBack)
        SettingsScreenId.TrustedImages -> sections.trustedImages(onBack)
        SettingsScreenId.BlockedSenders -> sections.blockedSenders(onBack)
        // With the flag off (a screen restored after it was turned off) there is no S/MIME screen: Advanced instead.
        SettingsScreenId.SmimeCertificates ->
            sections.smimeCertificates?.invoke(onBack) ?: AdvancedScreen(sections, onOpen, onBack)
        SettingsScreenId.PgpKeys -> sections.pgpKeys?.invoke(onBack) ?: AdvancedScreen(sections, onOpen, onBack)
        SettingsScreenId.Encryption,
        SettingsScreenId.Top,
        SettingsScreenId.About,
        SettingsScreenId.Account,
        -> Unit
    }
}
