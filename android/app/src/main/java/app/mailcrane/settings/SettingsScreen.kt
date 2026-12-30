package app.mailcrane.settings

import android.Manifest
import android.content.pm.PackageManager
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.security.CryptoUi
import app.mailcrane.settings.groups.AllAccountsScreen
import app.mailcrane.settings.groups.DENSITY_CHOICES
import app.mailcrane.settings.groups.GroupSections
import app.mailcrane.settings.groups.GroupSettings
import app.mailcrane.settings.groups.LocalSettingsHighlight
import app.mailcrane.settings.groups.SettingsGroupScreen
import app.mailcrane.settings.groups.THEME_CHOICES
import app.mailcrane.settings.groups.undoSendLabel
import app.mailcrane.ui.components.MailcraneTopBar
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import javax.inject.Inject

@HiltViewModel
class SettingsViewModel
    @Inject
    constructor(
        private val settings: AppSettings,
    ) : ViewModel() {
        // Each is null until the settings file is read, so no row shows a default as the user's (#921, #581).
        val cleanLinks: StateFlow<Boolean?> =
            settings.cleanLinks.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

        fun setCleanLinks(enabled: Boolean) {
            viewModelScope.launch { settings.setCleanLinks(enabled) }
        }

        val confirmLinks: StateFlow<Boolean?> =
            settings.confirmLinks.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

        fun setConfirmLinks(enabled: Boolean) {
            viewModelScope.launch { settings.setConfirmLinks(enabled) }
        }

        val undoSendSeconds: StateFlow<Int?> =
            settings.undoSendSeconds.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

        fun setUndoSendSeconds(seconds: Int) {
            viewModelScope.launch { settings.setUndoSendSeconds(seconds) }
        }

        val attachmentReminder: StateFlow<Boolean?> =
            settings.attachmentReminder.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

        fun setAttachmentReminder(enabled: Boolean) {
            viewModelScope.launch { settings.setAttachmentReminder(enabled) }
        }

        val themeMode: StateFlow<ThemeMode?> =
            settings.themeMode.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)
        val dynamicColor: StateFlow<Boolean?> =
            settings.dynamicColor.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)
        val darkMessageBodies: StateFlow<Boolean?> =
            settings.darkMessageBodies.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

        fun setThemeMode(mode: ThemeMode) {
            viewModelScope.launch { settings.setThemeMode(mode) }
        }

        fun setDynamicColor(enabled: Boolean) {
            viewModelScope.launch { settings.setDynamicColor(enabled) }
        }

        val hideContentOutsideApp: StateFlow<Boolean?> =
            settings.hideContentOutsideApp.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

        fun setHideContentOutsideApp(hide: Boolean) {
            viewModelScope.launch { settings.setHideContentOutsideApp(hide) }
        }

        val groupByConversation: StateFlow<Boolean?> =
            settings.groupByConversation.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

        fun setGroupByConversation(enabled: Boolean) {
            viewModelScope.launch { settings.setGroupByConversation(enabled) }
        }

        val mailboxDensity: StateFlow<MailboxDensity?> =
            settings.mailboxDensity.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

        fun setMailboxDensity(density: MailboxDensity) {
            viewModelScope.launch { settings.setMailboxDensity(density) }
        }

        val contactPhotos: StateFlow<Boolean?> =
            settings.contactPhotos.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

        fun setContactPhotos(enabled: Boolean) {
            viewModelScope.launch { settings.setContactPhotos(enabled) }
        }

        fun setDarkMessageBodies(enabled: Boolean) {
            viewModelScope.launch { settings.setDarkMessageBodies(enabled) }
        }

        val swipeRight: StateFlow<SwipeAction?> =
            settings.swipeRight.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)
        val swipeLeft: StateFlow<SwipeAction?> =
            settings.swipeLeft.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

        fun setSwipeRight(action: SwipeAction) {
            viewModelScope.launch { settings.setSwipeRight(action) }
        }

        fun setSwipeLeft(action: SwipeAction) {
            viewModelScope.launch { settings.setSwipeLeft(action) }
        }
    }

/**
 * The app's settings (#772): a short list of groups, each opening its own screen, under the accounts. Per-account
 * options live on each account's own page, opened from its row (#396). Search in the top bar opens a setting's
 * group with its row highlighted (#774). Each account's rules are on its page (#775).
 */
@Composable
fun SettingsScreen(
    onBack: () -> Unit,
    accounts: List<app.mailcrane.core.AccountSummary> = emptyList(),
    onAddAccount: (() -> Unit)? = null,
    onRemoveAccount: (Long) -> Unit = {},
    onAccountsChanged: () -> Unit = {},
    viewModel: SettingsViewModel = hiltViewModel(),
) {
    // Made before the pages below replace the list, so Back from them lands where the user was.
    val listScroll = rememberScrollState()
    var screen by rememberSaveable(stateSaver = settingsScreenIdSaver) { mutableStateOf(SettingsScreenId.Top) }
    var highlight by rememberSaveable { mutableStateOf<String?>(null) }
    var searching by rememberSaveable { mutableStateOf(false) }
    var allAccounts by rememberSaveable { mutableStateOf(false) }
    var openAccount by rememberSaveable { mutableStateOf<Long?>(null) }
    // Shown once: cleared after the highlight, so a rotation doesn't flash and scroll to it again (#873 review).
    LaunchedEffect(highlight) {
        if (highlight != null) {
            delay(HIGHLIGHT_CLEAR_MILLIS)
            highlight = null
        }
    }
    if (searching) {
        BackHandler { searching = false }
        SettingsSearchScreen(
            onOpen = { target, key, accountId ->
                searching = false
                when (target) {
                    SettingsScreenId.Account -> {
                        // Its row highlighted on the account's page, Rules opened (#881).
                        openAccount = accountId
                        highlight = key
                    }
                    SettingsScreenId.Top -> Unit
                    SettingsScreenId.About -> screen = target
                    else -> {
                        screen = target
                        highlight = key
                    }
                }
            },
            onBack = { searching = false },
        )
        return
    }
    if (screen == SettingsScreenId.About) {
        BackHandler { screen = SettingsScreenId.Top }
        AboutScreen(onBack = { screen = SettingsScreenId.Top })
        return
    }
    val account = accounts.firstOrNull { it.id == openAccount }
    if (account != null) {
        BackHandler { openAccount = null }
        AccountSettingsPage(
            account = account,
            onBack = { openAccount = null },
            onRemove = onRemoveAccount,
            onChanged = onAccountsChanged,
            highlight = highlight,
        )
        return
    }
    if (allAccounts && onAddAccount != null) {
        BackHandler { allAccounts = false }
        AllAccountsScreen(accounts, onAddAccount, onOpen = { openAccount = it }, onBack = { allAccounts = false })
        return
    }
    val cleanLinks by viewModel.cleanLinks.collectAsStateWithLifecycle()
    val confirmLinks by viewModel.confirmLinks.collectAsStateWithLifecycle()
    val undoSend by viewModel.undoSendSeconds.collectAsStateWithLifecycle()
    val attachmentReminder by viewModel.attachmentReminder.collectAsStateWithLifecycle()
    val themeMode by viewModel.themeMode.collectAsStateWithLifecycle()
    val dynamicColor by viewModel.dynamicColor.collectAsStateWithLifecycle()
    val darkBodies by viewModel.darkMessageBodies.collectAsStateWithLifecycle()
    val grouped by viewModel.groupByConversation.collectAsStateWithLifecycle()
    val density by viewModel.mailboxDensity.collectAsStateWithLifecycle()
    val photosSetting by viewModel.contactPhotos.collectAsStateWithLifecycle()
    // Contact photos (M4-24): on only after the user allows reading contacts. Refusing leaves it off.
    val context = LocalContext.current
    val contactsAllowed =
        ContextCompat.checkSelfPermission(context, Manifest.permission.READ_CONTACTS) ==
            PackageManager.PERMISSION_GRANTED
    val askContacts =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            viewModel.setContactPhotos(granted)
        }
    val hideOutside by viewModel.hideContentOutsideApp.collectAsStateWithLifecycle()
    val swipeRight by viewModel.swipeRight.collectAsStateWithLifecycle()
    val swipeLeft by viewModel.swipeLeft.collectAsStateWithLifecycle()
    if (screen != SettingsScreenId.Top) {
        val back = {
            screen = settingsBack(screen)
            highlight = null
        }
        BackHandler(onBack = back)
        val settings =
            GroupSettings(
                appearance =
                    AppearanceSettings(
                        mode = themeMode,
                        dynamicColor = dynamicColor,
                        darkMessageBodies = darkBodies,
                        groupByConversation = grouped,
                        onGroupByConversationChange = viewModel::setGroupByConversation,
                        density = density,
                        onDensityChange = viewModel::setMailboxDensity,
                        // Shown as on only while the permission still allows it.
                        contactPhotos = photosSetting?.let { it && contactsAllowed },
                        onContactPhotosChange = { on ->
                            when {
                                !on -> viewModel.setContactPhotos(false)
                                contactsAllowed -> viewModel.setContactPhotos(true)
                                else -> askContacts.launch(Manifest.permission.READ_CONTACTS)
                            }
                        },
                        onModeChange = viewModel::setThemeMode,
                        onDynamicColorChange = viewModel::setDynamicColor,
                        onDarkMessageBodiesChange = viewModel::setDarkMessageBodies,
                    ),
                swipe =
                    SwipeSettings(
                        right = swipeRight,
                        left = swipeLeft,
                        onRightChange = viewModel::setSwipeRight,
                        onLeftChange = viewModel::setSwipeLeft,
                    ),
                undoSendSeconds = undoSend,
                onUndoSendChange = viewModel::setUndoSendSeconds,
                attachmentReminder = attachmentReminder,
                onAttachmentReminderChange = viewModel::setAttachmentReminder,
                cleanLinks = cleanLinks,
                onCleanLinksChange = viewModel::setCleanLinks,
                confirmLinks = confirmLinks,
                onConfirmLinksChange = viewModel::setConfirmLinks,
                hideOutside = hideOutside,
                onHideOutsideChange = viewModel::setHideContentOutsideApp,
            )
        val sections =
            GroupSections(
                // The same list as the account rows at the top level, so Notifications lists them in that order.
                accounts = accounts,
                reading = { ReadingSection() },
                startView = if (accounts.isNotEmpty()) ({ StartViewSection(accounts) }) else null,
                // The group's title already names them (#873 review).
                notifications = { NotificationsSection(showHeading = false) },
                push = { PushSection() },
                appLock = { AppLockSection() },
                advanced = { AdvancedSection(showHeading = false) },
                debugTools = { DebugToolsSection(onAccountsChanged) },
                // Every account's list, each its own section (#2024); new view models each time it opens, so it
                // starts with no search typed.
                trustedImages = { back ->
                    PageViewModels(TRUSTED_IMAGES_ALL) {
                        TrustedImageSendersPage(accounts, onBack = back, key = TRUSTED_IMAGES_ALL)
                    }
                },
                // As the trusted senders' (#3025): read again each time it opens.
                blockedSenders = { back ->
                    PageViewModels(BLOCKED_SENDERS_PAGE) { BlockedSendersPage(accounts, onBack = back) }
                },
                // Only with the crypto flag on (#669): off, Advanced has no row and nothing opens the screen.
                smimeCertificates =
                    if (CryptoUi.enabled) {
                        { back -> PageViewModels(SMIME_CERTIFICATES_PAGE) { SmimeCertificatesScreen(accounts, back) } }
                    } else {
                        null
                    },
                // The OpenPGP keys (#529), likewise only with the crypto flag on.
                pgpKeys =
                    if (CryptoUi.enabled) {
                        { back -> PageViewModels(PGP_KEYS_PAGE) { PgpKeysScreen(accounts, back) } }
                    } else {
                        null
                    },
            )
        CompositionLocalProvider(LocalSettingsHighlight provides highlight) {
            // Advanced opens Push wake-ups, whose Back returns to Advanced (#1282).
            SettingsGroupScreen(screen, settings, sections, onBack = back, onOpen = {
                screen = it
                highlight = null
            })
        }
        return
    }
    val notificationSettings = hiltViewModel<NotificationSettingsViewModel>()
    val notificationsEnabled by notificationSettings.enabled.collectAsStateWithLifecycle()
    // As the Notifications group shows it: on only while Android allows it, re-read on return (#873 review).
    var notificationsAllowed by remember { mutableStateOf(notificationSettings.allowed()) }
    LifecycleResumeEffect(Unit) {
        notificationsAllowed = notificationSettings.allowed()
        onPauseOrDispose {}
    }
    val appLockOn by hiltViewModel<AppLockSettingsViewModel>().enabled.collectAsStateWithLifecycle()
    val backgroundDownload by hiltViewModel<AdvancedSettingsViewModel>()
        .backgroundDownload
        .collectAsStateWithLifecycle()
    SettingsContent(
        onBack = onBack,
        status =
            SettingsStatus(
                grouped = grouped,
                undoSendSeconds = undoSend,
                notificationsOn = notificationsEnabled,
                notificationsAllowed = notificationsAllowed,
                theme = themeMode,
                density = density,
                appLockOn = appLockOn,
                backgroundDownload = backgroundDownload,
            ),
        onOpenGroup = { screen = it },
        onSearch = { searching = true },
        onAbout = { screen = SettingsScreenId.About },
        scroll = listScroll,
    ) {
        if (onAddAccount != null) {
            AccountsSection(
                accounts,
                onAdd = onAddAccount,
                onOpen = { openAccount = it },
                onShowAll = { allAccounts = true },
            )
        }
    }
}

/** How long a Search target stays marked: the highlight, plus time for the rows above it to settle. */
private const val HIGHLIGHT_CLEAR_MILLIS = 2_000L

/** The values the top level shows under each group's name (#774). */
data class SettingsStatus(
    // The caller passes null for a value not yet read, and its group then shows no status (#921). The defaults are
    // for previews and tests only.
    val grouped: Boolean? = true,
    val undoSendSeconds: Int? = DEFAULT_UNDO_SEND_SECONDS,
    val notificationsOn: Boolean? = true,
    /** Whether Android lets the app notify; switched on but blocked reads as blocked, not On. */
    val notificationsAllowed: Boolean = true,
    val theme: ThemeMode? = ThemeMode.SYSTEM,
    val density: MailboxDensity? = MailboxDensity.COMFORTABLE,
    val appLockOn: Boolean? = false,
    val backgroundDownload: BackgroundDownloadSetting? = BackgroundDownloadSetting.WIFI_ONLY,
)

/**
 * The groups on the top level, in #772's order. Encryption joins them behind the crypto flag, which doesn't exist
 * yet.
 */
val SETTINGS_GROUPS =
    listOf(
        SettingsScreenId.General,
        SettingsScreenId.Notifications,
        SettingsScreenId.Appearance,
        SettingsScreenId.PrivacyAndSecurity,
        SettingsScreenId.Advanced,
    )

/** The top level of Settings: the accounts, then one row per group with its current value, then About. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsContent(
    onBack: () -> Unit,
    status: SettingsStatus = SettingsStatus(),
    onOpenGroup: (SettingsScreenId) -> Unit = {},
    onSearch: () -> Unit = {},
    onAbout: () -> Unit = {},
    /** The list's scroll position, kept by the caller so it survives a group, an account page or About. */
    scroll: ScrollState = rememberScrollState(),
    // Last, so callers can pass it as a trailing lambda.
    accountSection: @Composable () -> Unit = {},
) {
    Scaffold(
        topBar = {
            MailcraneTopBar(
                // The screen's heading for TalkBack (M6-01, #1048).
                title = stringResource(R.string.settings_title),
                navigationIcon = {
                    IconButton(onClick = onBack) {
                        Icon(
                            painter = painterResource(R.drawable.ic_mc_back),
                            contentDescription = stringResource(R.string.settings_back),
                        )
                    }
                },
                actions = {
                    IconButton(onClick = onSearch) {
                        Icon(
                            painter = painterResource(R.drawable.ic_mc_search),
                            contentDescription = stringResource(R.string.search_settings_hint),
                        )
                    }
                },
            )
        },
    ) { padding ->
        // One divider, between the accounts and the app's settings; the groups and About are one section (#1283).
        SettingsList(padding, scroll) {
            accountSection()
            HorizontalDivider(Modifier.padding(top = 8.dp))
            for (group in SETTINGS_GROUPS) {
                OpeningRow(
                    title = stringResource(group.title),
                    // Empty until read (#921), holding the line's place so the rows don't move when it comes.
                    summary = groupStatus(group, status),
                    onClick = { onOpenGroup(group) },
                    modifier = Modifier.testTag("group-${group.name}"),
                )
            }
            OpeningRow(
                title = stringResource(R.string.about_title),
                summary = stringResource(R.string.about_settings_summary),
                onClick = onAbout,
                modifier = Modifier.testTag("group-About"),
            )
        }
    }
}

/** A group's one-line status, for example "Follow the system · Comfortable". */
@Composable
internal fun groupStatus(
    group: SettingsScreenId,
    s: SettingsStatus,
): String {
    // Empty until the group's values are read, rather than a default as if it were the user's (#921).
    val grouped = s.grouped
    val undoSend = s.undoSendSeconds
    val notificationsOn = s.notificationsOn
    val theme = s.theme
    val density = s.density
    val appLockOn = s.appLockOn
    val backgroundDownload = s.backgroundDownload
    return when (group) {
        // "Grouped by conversation · Undo send: 10 seconds" (#1282).
        SettingsScreenId.General ->
            if (grouped == null || undoSend == null) {
                ""
            } else {
                val conversations =
                    stringResource(
                        if (grouped) R.string.settings_status_grouped else R.string.settings_status_not_grouped,
                    )
                stringResource(
                    R.string.settings_status_pair,
                    conversations,
                    stringResource(R.string.settings_status_undo_send, undoSendLabel(undoSend)),
                )
            }
        SettingsScreenId.Notifications ->
            when {
                notificationsOn == null -> ""
                !notificationsOn -> stringResource(R.string.settings_status_off)
                s.notificationsAllowed -> stringResource(R.string.settings_status_on)
                else -> stringResource(R.string.settings_status_blocked)
            }
        SettingsScreenId.Appearance ->
            if (theme == null || density == null) {
                ""
            } else {
                stringResource(
                    R.string.settings_status_pair,
                    stringResource(THEME_CHOICES.first { it.first == theme }.second),
                    stringResource(DENSITY_CHOICES.first { it.first == density }.second),
                )
            }
        SettingsScreenId.PrivacyAndSecurity ->
            when (appLockOn) {
                null -> ""
                true -> stringResource(R.string.settings_status_app_lock_on)
                false -> stringResource(R.string.settings_status_app_lock_off)
            }
        SettingsScreenId.Advanced ->
            if (backgroundDownload == null) "" else stringResource(backgroundDownloadLabel(backgroundDownload))
        SettingsScreenId.Encryption,
        SettingsScreenId.PushWakeUps,
        SettingsScreenId.TrustedImages,
        SettingsScreenId.BlockedSenders,
        SettingsScreenId.SmimeCertificates,
        SettingsScreenId.PgpKeys,
        SettingsScreenId.Top,
        SettingsScreenId.About,
        SettingsScreenId.Account,
        -> ""
    }
}

/**
 * The appearance settings and what changing them does. The caller passes null for a value not yet read (#921); the
 * defaults are for previews and tests only.
 */
data class AppearanceSettings(
    val mode: ThemeMode? = ThemeMode.SYSTEM,
    val dynamicColor: Boolean? = true,
    val darkMessageBodies: Boolean? = false,
    val onModeChange: (ThemeMode) -> Unit = {},
    val onDynamicColorChange: (Boolean) -> Unit = {},
    val onDarkMessageBodiesChange: (Boolean) -> Unit = {},
    val groupByConversation: Boolean? = true,
    val onGroupByConversationChange: (Boolean) -> Unit = {},
    val density: MailboxDensity? = MailboxDensity.COMFORTABLE,
    val onDensityChange: (MailboxDensity) -> Unit = {},
    val contactPhotos: Boolean? = false,
    val onContactPhotosChange: (Boolean) -> Unit = {},
)

/** The two swipe settings and what changing them does; null for one not yet read (#921), the defaults for previews. */
data class SwipeSettings(
    val right: SwipeAction? = DEFAULT_SWIPE_RIGHT,
    val left: SwipeAction? = DEFAULT_SWIPE_LEFT,
    val onRightChange: (SwipeAction) -> Unit = {},
    val onLeftChange: (SwipeAction) -> Unit = {},
)

/** The name of a swipe choice. */
fun swipeLabel(action: SwipeAction): Int =
    when (action) {
        SwipeAction.NONE -> R.string.swipe_none
        SwipeAction.ARCHIVE -> R.string.swipe_archive
        SwipeAction.DELETE -> R.string.swipe_delete
        SwipeAction.READ_UNREAD -> R.string.swipe_read_unread
        SwipeAction.FLAG -> R.string.swipe_flag
        SwipeAction.MOVE -> R.string.swipe_move
    }

/**
 * A row's switch. While its value is unread ([checked] null) an invisible, silent one holds its place, so the row's
 * text doesn't reflow when the value comes (#921 review); the row itself ignores a tap until then.
 */
@Composable
internal fun LoadingSwitch(checked: Boolean?) {
    Switch(
        checked = checked == true,
        onCheckedChange = null,
        modifier = if (checked == null) Modifier.alpha(0f).clearAndSetSemantics {} else Modifier,
    )
}
