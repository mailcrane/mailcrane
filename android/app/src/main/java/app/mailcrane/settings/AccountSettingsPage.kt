package app.mailcrane.settings

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.provider.Settings
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import androidx.lifecycle.viewmodel.compose.LocalViewModelStoreOwner
import androidx.lifecycle.viewmodel.compose.rememberViewModelStoreOwner
import app.mailcrane.R
import app.mailcrane.core.AccountDetails
import app.mailcrane.core.AccountDetailsCore
import app.mailcrane.core.AccountProtocol
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.RulesCore
import app.mailcrane.core.RulesFailure
import app.mailcrane.core.SignInKind
import app.mailcrane.core.SyncFailure
import app.mailcrane.notify.MailNotifier
import app.mailcrane.security.CryptoUi
import app.mailcrane.settings.groups.Highlightable
import app.mailcrane.settings.groups.LocalSettingsHighlight
import app.mailcrane.ui.account.OnSignedIn
import app.mailcrane.ui.account.SignInAgainBanner
import app.mailcrane.ui.account.SignInAgainViewModel
import app.mailcrane.ui.account.UpdatePasswordDialog
import app.mailcrane.ui.components.MailcraneTopBar
import app.mailcrane.ui.text.isolate
import app.mailcrane.ui.text.shownName
import app.mailcrane.ui.theme.outlinedButtonBorder
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** What an account's page can open in its place (#775); its trusted picture senders since #2024. */
enum class AccountSubPage { RULES, SERVER, SIGNATURE, TRUSTED_IMAGES, RECIPIENT_CHECKS }

/**
 * Lets the page's sections open its Rules, Server settings, Signature (#775, #1284) and trusted picture senders
 * (#2024) pages.
 */
interface AccountPageScope {
    /** Whether Rules was opened on this visit: its own view model then has the current rules. */
    val rulesOpened: Boolean

    fun open(page: AccountSubPage)
}

/**
 * One account's own page (#396, an entity screen since #775): titled with the account's name and address,
 * then everything about that account and nothing else ([sections]: by default the status line, Sign-in, Your
 * name, Signature, Notifications, Sent copies, Colour, Rules and Server settings, #1284, then the trusted image
 * senders' row, #555 and #2024), and Remove last.
 * Every option edits [account] only, whichever mailbox was open behind Settings.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun AccountSettingsPage(
    account: AccountSummary,
    onBack: () -> Unit,
    onRemove: (Long) -> Unit,
    onChanged: () -> Unit = {},
    /**
     * The registry key Search opened this page for (#881): that row is highlighted, and `rules` and
     * `signature` open their pages directly (#1284), as `authserv_id` opens Server settings, where its field is.
     */
    highlight: String? = null,
    sections: @Composable AccountPageScope.(Long) -> Unit = { _ -> AccountRows(account, onChanged) },
    /** The Remove dialog's warning about the account's unsent Outbox messages (#1462), or null for none. */
    removeWarning: @Composable (Long) -> String? = { id -> unsentWarning(id) },
    /** Server settings, given the highlight to show and what Back does. */
    serverPage: @Composable (highlight: String?, onLeave: () -> Unit) -> Unit = { shown, leave ->
        AccountServerPage(account.id, shown, leave)
    },
) {
    var confirmRemove by rememberSaveable { mutableStateOf(false) }
    val openRules = highlight == RULES_KEY
    var subPage by rememberSaveable { mutableStateOf(subPageFor(highlight)) }
    var rulesOpened by rememberSaveable { mutableStateOf(openRules) }
    var serverHighlightShown by rememberSaveable { mutableStateOf(false) }
    val scope =
        remember {
            object : AccountPageScope {
                override val rulesOpened: Boolean get() = rulesOpened

                override fun open(page: AccountSubPage) {
                    if (page == AccountSubPage.RULES) rulesOpened = true
                    subPage = page
                }
            }
        }
    // Outside the sub-pages, so coming back from Rules or Server settings keeps the place (#859 review).
    val pageScroll = rememberSaveable(saver = ScrollState.Saver) { ScrollState(0) }
    // Its own view models, new each time the page opens (#500), so the page always starts from the
    // account's saved settings. Account ids are never reused (ADR 0013), so a later account can't
    // inherit another's signature, colour or authentication server name either. Around the Rules and
    // Server pages too, so coming back from them keeps what was typed here.
    PageViewModels(account.id) {
        when (subPage) {
            AccountSubPage.RULES -> {
                BackHandler { subPage = null }
                RulesScreen(accountId = account.id, onBack = { subPage = null }, accountName = accountName(account))
                return@PageViewModels
            }
            AccountSubPage.SERVER -> {
                // Search's highlight is for the first opening only (#1777 review).
                serverPage(highlight.takeIf { !serverHighlightShown }) {
                    serverHighlightShown = true
                    subPage = null
                }
                return@PageViewModels
            }
            AccountSubPage.SIGNATURE -> {
                BackHandler { subPage = null }
                SignatureScreen(accountId = account.id, onBack = { subPage = null })
                return@PageViewModels
            }
            AccountSubPage.TRUSTED_IMAGES -> {
                // The page handles Back itself. The row's own view model, so the page and the count it showed agree (#2024).
                TrustedImageSendersPage(
                    listOf(account),
                    onBack = { subPage = null },
                    key = trustedImagesKey(account.id),
                )
                return@PageViewModels
            }
            AccountSubPage.RECIPIENT_CHECKS -> {
                BackHandler { subPage = null }
                RecipientChecksScreen(accountId = account.id, onBack = { subPage = null })
                return@PageViewModels
            }
            null -> Unit
        }
        Scaffold(
            topBar = {
                MailcraneTopBar(
                    title = {
                        Column(Modifier.semantics(mergeDescendants = true) { heading() }) {
                            Text(accountName(account), maxLines = 1, overflow = TextOverflow.Ellipsis)
                            if (showsAddressApart(account)) {
                                Text(
                                    account.email,
                                    style = MaterialTheme.typography.bodyMedium,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                    },
                    subtitleStyle = if (showsAddressApart(account)) MaterialTheme.typography.bodyMedium else null,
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
            // As wide as the other settings screens, centred on a wide screen (#1283).
            SettingsList(padding, pageScroll, Modifier.testTag("account-settings-${account.id}")) {
                // A key that opened a sub-page was shown there: coming back doesn't light it up again (#1777 review).
                CompositionLocalProvider(LocalSettingsHighlight provides highlight.takeIf { subPageFor(it) == null }) {
                    scope.sections(account.id)
                }
                // Last, and it asks first (P7).
                OutlinedButton(
                    onClick = { confirmRemove = true },
                    border = outlinedButtonBorder(),
                    modifier = Modifier.padding(horizontal = 16.dp, vertical = 24.dp).testTag("account-remove"),
                ) {
                    Text(stringResource(R.string.accounts_remove_account))
                }
            }
        }
        // Inside the page's view models, so the warning reads the page's own state (#1462).
        if (confirmRemove) {
            val lost = removeWarning(account.id)
            AlertDialog(
                onDismissRequest = { confirmRemove = false },
                title = { Text(stringResource(R.string.accounts_remove_title, isolate(account.email))) },
                text = {
                    Column {
                        Text(stringResource(R.string.accounts_remove_text))
                        // What's still waiting to go is lost with the account (#1462).
                        if (lost != null) {
                            Text(
                                lost,
                                modifier = Modifier.padding(top = 8.dp).testTag("account-remove-unsent"),
                                fontWeight = FontWeight.Bold,
                            )
                        }
                    }
                },
                confirmButton = {
                    TextButton(onClick = {
                        confirmRemove = false
                        onRemove(account.id)
                        onBack()
                    }) { Text(stringResource(R.string.accounts_remove)) }
                },
                dismissButton = {
                    TextButton(onClick = { confirmRemove = false }) { Text(stringResource(R.string.accounts_cancel)) }
                },
            )
        }
    }
}

/** The sub-page Search opens directly for the registry key [highlight], or null for a row on the page itself. */
internal fun subPageFor(highlight: String?): AccountSubPage? =
    when (highlight) {
        RULES_KEY -> AccountSubPage.RULES
        SIGNATURE_KEY -> AccountSubPage.SIGNATURE
        AUTHSERV_KEY -> AccountSubPage.SERVER
        else -> null
    }

/**
 * Gives [content] a view model store of its own for one opening of an account's page (#500): lifecycle's
 * `rememberViewModelStoreOwner()` (#518). It is cleared when the page leaves the composition (Back, or
 * after Remove) and kept across a rotation through its parent, so a later page for the same account
 * starts from that account's saved settings. Saved state is per owner, and Hilt's factory and extras
 * come from the activity, so `hiltViewModel` works as before. Keyed by the account, so another
 * account's page never shares it; [key] is any other page's name (the trusted picture senders', #2024).
 */
@Composable
internal fun PageViewModels(
    key: Any,
    content: @Composable () -> Unit,
) {
    if (LocalViewModelStoreOwner.current == null) {
        content()
        return
    }
    key(key) {
        val owner = rememberViewModelStoreOwner()
        CompositionLocalProvider(LocalViewModelStoreOwner provides owner) { content() }
    }
}

/**
 * What removing the account loses from its Outbox (#1462): counted again as the dialog opens, as a message may
 * have failed since the page showed. Null when nothing is waiting.
 */
@Composable
private fun unsentWarning(accountId: Long): String? {
    val page = accountPageViewModel(accountId)
    // Until this opening's count is in, the warning says they may be lost: Remove works at once, and the page's
    // count may be missing or old.
    var counted by remember { mutableStateOf(false) }
    LaunchedEffect(page) {
        page.countUnsent()
        counted = true
    }
    val read by page.state.collectAsStateWithLifecycle()
    val unsent = read.unsent
    return when {
        // Null too while a newer count than this opening's runs (#1554 review): it says they may be lost.
        !counted || read.unsentUnknown || unsent == null -> stringResource(R.string.accounts_remove_unsent_unknown)
        unsent != null && unsent > 0 -> pluralStringResource(R.plurals.accounts_remove_unsent, unsent, unsent)
        else -> null
    }
}

/** An account's Server settings, with this page's view models. */
@Composable
private fun AccountServerPage(
    accountId: Long,
    highlight: String?,
    onLeave: () -> Unit,
) {
    AccountServerPageContent(
        pageViewModel = accountPageViewModel(accountId),
        // Server settings edits (#1460), in this page's store, so a check still running after Back
        // finishes and its result shows when the page opens again.
        editor =
            hiltViewModel<ServerEditViewModel, ServerEditViewModel.Factory>(
                key = "server-edit-$accountId",
                creationCallback = { factory -> factory.create(accountId) },
            ),
        highlight = highlight,
        onLeave = onLeave,
        // The authentication server name, under the servers it is about (#1284).
        advanced = { Highlightable(listOf(AUTHSERV_KEY)) { AccountAdvancedSection(accountId) } },
    )
}

/** Server settings for [pageViewModel]'s account: it loads the servers whichever way it was opened. */
@Composable
internal fun AccountServerPageContent(
    pageViewModel: AccountPageViewModel,
    editor: ServerEditViewModel,
    highlight: String?,
    onLeave: () -> Unit,
    advanced: @Composable () -> Unit,
) {
    val page by pageViewModel.state.collectAsStateWithLifecycle()
    val edit by editor.state.collectAsStateWithLifecycle()
    // Leaving: the saved confirmation has been seen (#1747 review).
    val leave = {
        editor.leave()
        onLeave()
    }
    BackHandler { leave() }
    // Every way in loads the servers: Search opens this page without the account page's rows, which load
    // them otherwise (#1777 review).
    LaunchedEffect(pageViewModel) { pageViewModel.refresh() }
    // Saved: show the servers as stored now.
    LaunchedEffect(edit.saved) { if (edit.saved) pageViewModel.refresh() }
    CompositionLocalProvider(LocalSettingsHighlight provides highlight) {
        ServerSettingsView(
            details = page.details,
            failed = page.detailsFailed,
            onBack = leave,
            edit = edit,
            actions =
                ServerEditActions(
                    onEdit = { page.details?.let(editor::startEditing) },
                    onImapHostChange = editor::onImapHostChange,
                    onImapPortChange = editor::onImapPortChange,
                    onImapSecurityChange = editor::onImapSecurityChange,
                    onSmtpHostChange = editor::onSmtpHostChange,
                    onSmtpPortChange = editor::onSmtpPortChange,
                    onSmtpSecurityChange = editor::onSmtpSecurityChange,
                    onPasswordChange = editor::onPasswordChange,
                    onTogglePasswordVisible = editor::onTogglePasswordVisible,
                    onSave = editor::save,
                    onConfirmNewServer = editor::confirmNewServer,
                    onKeepEditing = editor::keepEditing,
                    onDiscard = editor::discard,
                    onBackInForm = editor::onBack,
                ),
            advanced = advanced,
        )
    }
}

/** The page's own view model, shared by its rows and its Server settings page. */
@Composable
private fun accountPageViewModel(accountId: Long): AccountPageViewModel =
    hiltViewModel<AccountPageViewModel, AccountPageViewModel.Factory>(
        key = "account-page-$accountId",
        creationCallback = { factory -> factory.create(accountId) },
    )

/** The account's rows, in #772's order, each editing that account only. */
@Composable
private fun AccountPageScope.AccountRows(
    account: AccountSummary,
    onChanged: () -> Unit,
) {
    val viewModel = accountPageViewModel(account.id)
    val read by viewModel.state.collectAsStateWithLifecycle()
    LaunchedEffect(viewModel) { viewModel.refresh() }
    // Once Rules was opened, its view model (the same one, in this page's store) holds the rules as they
    // are, including a save still finishing after Back (#859 review).
    val state =
        if (rulesOpened) {
            val rules =
                hiltViewModel<RulesViewModel, RulesViewModel.Factory>(
                    key = "rules-${account.id}",
                    creationCallback = { factory -> factory.create(account.id) },
                )
            val listed by rules.state.collectAsStateWithLifecycle()
            if (listed.loading) read else read.copy(ruleCount = listed.rules.size)
        } else {
            read
        }
    val context = LocalContext.current
    var updatingPassword by rememberSaveable { mutableStateOf(false) }
    if (updatingPassword) {
        val signIn = hiltViewModel<SignInAgainViewModel>(key = "sign-in-again-${account.id}")
        // Closes once a sign-in finishes after it opened, even across a recreation (#1150).
        OnSignedIn(signIn, account.id) {
            updatingPassword = false
            // A password can become an app token, or back, so the page reads how it signs in again (#1854).
            viewModel.refresh()
            // When the page shows the Sign in again banner, it re-reads the accounts for this sign-in (#1153 review).
            if (!account.needsSignIn) onChanged()
        }
        UpdatePasswordDialog(
            account = account,
            viewModel = signIn,
            onDismiss = {
                updatingPassword = false
                signIn.dismissPasswordError()
            },
        )
    }
    AccountRowsContent(
        account = account,
        state = state,
        onNotifications = { openNotificationSettings(context, account) },
        onOpen = { open(it) },
        onUpdatePassword = { updatingPassword = true },
        signInAgain = {
            SignInAgainBanner(
                account,
                onSignedIn = {
                    viewModel.refresh()
                    onChanged()
                },
            )
        },
        yourName = {
            DisplayNameSection(account, onChanged = onChanged, jmap = state.details?.protocol == AccountProtocol.JMAP)
        },
        signature = { SignatureRow(account.id, onOpen = { open(AccountSubPage.SIGNATURE) }) },
        recipientChecks = { RecipientChecksRow(account.id, onOpen = { open(AccountSubPage.RECIPIENT_CHECKS) }) },
        sentCopies = { SaveSentSection(account.id) },
        readReceipts = { ReadReceiptsSection(account.id) },
        colour = { AccountColorSection(account.id, onChanged = onChanged) },
        trustedImages = { TrustedImagesRow(account, onOpen = { open(AccountSubPage.TRUSTED_IMAGES) }) },
        // Only with the crypto flag on (#529): off, the page has no Encryption section.
        encryption = { if (CryptoUi.enabled) PgpEncryptionSection(account.id) },
    )
}

/**
 * The rows of an account's page, one line each, in #1284's order: the status line, Sign-in, Your name, Signature,
 * Notifications, Sent copies, Read receipts (#264), Colour, Rules and Server settings, then the trusted image senders'
 * row (#555, #2024), then Encryption (#529) behind the crypto flag.
 * The rows that read their own settings come in as slots.
 */
@Composable
internal fun AccountRowsContent(
    account: AccountSummary,
    state: AccountPageState,
    onNotifications: () -> Unit,
    onOpen: (AccountSubPage) -> Unit,
    signInAgain: @Composable () -> Unit,
    yourName: @Composable () -> Unit,
    signature: @Composable () -> Unit,
    sentCopies: @Composable () -> Unit,
    /** The own domains for Compose's outside note and the Reply all question (#3020). */
    recipientChecks: @Composable () -> Unit = {},
    /** Ask or Never for the read receipts other senders ask for (#264). */
    readReceipts: @Composable () -> Unit = {},
    colour: @Composable () -> Unit,
    /** Opens Update password for a password account (#766). */
    onUpdatePassword: () -> Unit = {},
    /** The row to the senders whose images load without asking (#555), with their count (#2024). */
    trustedImages: @Composable () -> Unit = {},
    /** Prefer encryption and Require screen lock to decrypt (#529): empty while the crypto flag is off. */
    encryption: @Composable () -> Unit = {},
) {
    StatusLine(account, state.details?.protocol)
    Highlightable(listOf("sign_in")) {
        SignInRow(account, state.details?.signIn, state.detailsFailed, signInAgain, onUpdatePassword)
    }
    Highlightable(listOf(DISPLAY_NAME_KEY)) { yourName() }
    Highlightable(listOf(SIGNATURE_KEY)) { signature() }
    recipientChecks()
    OpeningRow(
        title = stringResource(R.string.account_page_notifications_header),
        summary = stringResource(R.string.account_page_notifications_summary),
        onClick = onNotifications,
        modifier = Modifier.testTag("account-notifications"),
    )
    Highlightable(listOf("save_sent")) { sentCopies() }
    Highlightable(listOf("read_receipts")) { readReceipts() }
    Highlightable(listOf("account_color")) { colour() }
    OpeningRow(
        title = stringResource(R.string.account_page_rules_header),
        summary =
            state.ruleCount?.let { pluralStringResource(R.plurals.account_page_rules_count, it, it) }
                ?: stringResource(R.string.account_page_rules_unknown),
        onClick = { onOpen(AccountSubPage.RULES) },
        modifier = Modifier.testTag("account-rules"),
    )
    OpeningRow(
        title = stringResource(R.string.account_page_server_header),
        summary = stringResource(R.string.account_page_server_summary),
        onClick = { onOpen(AccountSubPage.SERVER) },
        modifier = Modifier.testTag("account-server"),
    )
    Highlightable(listOf(TRUSTED_IMAGES_KEY)) { trustedImages() }
    Highlightable(listOf(PGP_PREFER_ENCRYPT_KEY, PGP_SCREEN_LOCK_KEY)) { encryption() }
}

/** The protocol and whether the account is signed in: "IMAP · Signed in", or "Sign in again". */
@Composable
private fun StatusLine(
    account: AccountSummary,
    protocol: AccountProtocol?,
) {
    val status =
        stringResource(
            if (account.needsSignIn) {
                R.string.account_page_status_sign_in_again
            } else {
                R.string.account_page_status_signed_in
            },
        )
    val kind =
        when (protocol) {
            AccountProtocol.IMAP -> stringResource(R.string.account_page_protocol_imap)
            AccountProtocol.JMAP -> stringResource(R.string.account_page_protocol_jmap)
            null -> null
        }
    Text(
        if (kind == null) status else stringResource(R.string.account_page_status, kind, status),
        style = MaterialTheme.typography.bodyMedium,
        color =
            if (account.needsSignIn) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp).testTag("account-status"),
    )
}

/**
 * How the account signs in, as one row titled Sign-in (#1284). An account a server signed out shows the Sign in
 * again banner (#740, #766), whose action fits the account; a password account that's signed in can still change
 * its password here.
 */
@Composable
private fun SignInRow(
    account: AccountSummary,
    kind: SignInKind?,
    failed: Boolean,
    signInAgain: @Composable () -> Unit,
    onUpdatePassword: () -> Unit,
) {
    if (account.needsSignIn) {
        signInAgain()
        return
    }
    // Nothing to say yet while loading: no row over nothing (#859 review).
    if (kind == null && !failed) return
    val how =
        when (kind) {
            SignInKind.OAUTH -> R.string.account_page_sign_in_google
            SignInKind.PASSWORD -> R.string.account_page_sign_in_password
            SignInKind.TOKEN -> R.string.account_page_sign_in_token
            null -> R.string.account_page_details_failed
        }
    ListItem(
        headlineContent = { Text(stringResource(R.string.account_page_sign_in_header)) },
        supportingContent = { Text(stringResource(how)) },
    )
    // An app token is changed the same way as a password (#1854).
    if (kind == SignInKind.PASSWORD || kind == SignInKind.TOKEN) {
        // Opens a dialog on this page, so no chevron (#1283: a chevron opens a screen).
        ListItem(
            headlineContent = { Text(stringResource(R.string.account_page_update_password)) },
            supportingContent = { Text(stringResource(R.string.account_page_update_password_summary)) },
            modifier =
                Modifier
                    .clickable(role = Role.Button, onClick = onUpdatePassword)
                    .testTag("account-update-password"),
        )
    }
}

/**
 * This account's notification channel in the phone's settings (#775), created first if the account hasn't
 * had a notification yet, so its sound, vibration and display controls are always there (#859 review).
 */
internal fun openNotificationSettings(
    context: Context,
    account: AccountSummary,
) {
    val channel = MailNotifier.ensureChannel(context, account.id, account.email)
    val intent =
        Intent(Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS)
            .putExtra(Settings.EXTRA_CHANNEL_ID, channel)
            .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
            // Works from any context, not only an Activity's (#776: the test's application context threw).
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    try {
        context.startActivity(intent)
    } catch (_: ActivityNotFoundException) {
        // No settings screen for it on this phone: nothing to open.
    }
}

/** What the page reads about the account besides its settings (#775). */
data class AccountPageState(
    val details: AccountDetails? = null,
    val detailsFailed: Boolean = false,
    /** How many rules this account's Rules page lists, or null when they couldn't be read. */
    val ruleCount: Int? = null,
    /** How many Outbox messages removing the account would delete unsent (#1462), or null before it's read. */
    val unsent: Int? = null,
    /** The Outbox couldn't be read, so how many would be lost is unknown (#1462). */
    val unsentUnknown: Boolean = false,
)

/** An account's connection details and rule count, for its page (#775). */
@HiltViewModel(assistedFactory = AccountPageViewModel.Factory::class)
class AccountPageViewModel
    @AssistedInject
    constructor(
        private val core: AccountDetailsCore,
        private val rules: RulesCore,
        @Assisted private val accountId: Long,
    ) : ViewModel() {
        @AssistedFactory
        interface Factory {
            fun create(accountId: Long): AccountPageViewModel
        }

        private val _state = MutableStateFlow(AccountPageState())
        val state: StateFlow<AccountPageState> = _state.asStateFlow()

        private var reading: Job? = null

        /** Reads the details and the rule count again; the page calls it each time it shows. The newest wins. */
        fun refresh() {
            reading?.cancel()
            reading =
                viewModelScope.launch {
                    val details =
                        try {
                            core.accountDetails(accountId)
                        } catch (_: SyncFailure) {
                            null
                        }
                    // The same rules the Rules page lists: this account's and the ones for every account.
                    val count =
                        try {
                            rules.listRules().count { it.rule.accountId == null || it.rule.accountId == accountId }
                        } catch (_: RulesFailure) {
                            null
                        }
                    _state.update {
                        // A failed read keeps what was shown (#792).
                        it.copy(
                            details = details ?: it.details,
                            detailsFailed = details == null && it.details == null,
                            ruleCount = count ?: it.ruleCount,
                        )
                    }
                    countUnsent()
                }
        }

        /**
         * Counts the Outbox messages removing the account would lose (#1462); the Remove dialog calls it as it
         * opens, as one may have failed since the page showed. A failed read says it's unknown.
         */
        suspend fun countUnsent() {
            // The newest count wins (#1554 review): the page's refresh and the dialog's may overlap.
            val mine = ++unsentReads
            val unsent =
                try {
                    core.unsentCount(accountId)
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    // Not only OutboxFailure: any failure says it's unknown rather than end the page.
                    null
                }
            if (mine == unsentReads) _state.update { it.copy(unsent = unsent, unsentUnknown = unsent == null) }
        }

        /** Which [countUnsent] is the newest; an older one's result is dropped. Main thread only. */
        private var unsentReads = 0L
    }

/**
 * An account's name, or its address when it has none. A name stored before #1775 shows as From sends it, without the
 * characters that would make it read reordered.
 */
internal fun accountName(account: AccountSummary): String = shownName(account.displayName).ifEmpty { account.email }

/**
 * Whether the address is worth showing under the name: not when the name is the address (#396), nor when it has no
 * name to show (#1775: a stored name of only direction marks).
 */
internal fun showsAddressApart(account: AccountSummary): Boolean =
    shownName(account.displayName).let { it.isNotEmpty() && !it.trim().equals(account.email.trim(), ignoreCase = true) }

/** The Rules entry's registry key: Search opens the Rules page itself (#881). */
private const val RULES_KEY = "rules"

/** The Signature entry's registry key: Search opens the Signature page itself (#1284). */
internal const val SIGNATURE_KEY = "signature"

/** The sender name's registry key (#1284). */
internal const val DISPLAY_NAME_KEY = "display_name"

/** The authentication server name's registry key: Search opens Server settings, where the field is (#1284). */
internal const val AUTHSERV_KEY = "authserv_id"
