package app.mailcrane.settings

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.provider.Settings
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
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
import androidx.compose.material3.TopAppBar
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
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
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
import app.mailcrane.ui.account.SignInAgainBanner
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** What an account's page can open in its place (#775). */
enum class AccountSubPage { RULES, SERVER }

/** Lets the page's sections open its Rules and Server settings pages (#775). */
fun interface AccountPageScope {
    fun open(page: AccountSubPage)
}

/**
 * One account's own page (#396, an entity screen since #775): titled with the account's name and address,
 * then everything about that account and nothing else ([sections]: by default the status line, Sign-in,
 * Signature, Notifications, Sent copies, Colour, Rules, Server settings and Advanced), and Remove last.
 * Every option edits [account] only, whichever mailbox was open behind Settings.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun AccountSettingsPage(
    account: AccountSummary,
    onBack: () -> Unit,
    onRemove: (Long) -> Unit,
    onChanged: () -> Unit = {},
    sections: @Composable AccountPageScope.(Long) -> Unit = { _ -> AccountRows(account, onChanged) },
) {
    var confirmRemove by rememberSaveable { mutableStateOf(false) }
    var subPage by rememberSaveable { mutableStateOf<AccountSubPage?>(null) }
    val scope = remember { AccountPageScope { subPage = it } }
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
                BackHandler { subPage = null }
                val page by accountPageViewModel(account.id).state.collectAsStateWithLifecycle()
                ServerSettingsView(details = page.details, failed = page.detailsFailed, onBack = { subPage = null })
                return@PageViewModels
            }
            null -> Unit
        }
        Scaffold(
            topBar = {
                TopAppBar(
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
            Column(
                Modifier
                    .fillMaxSize()
                    .padding(padding)
                    .verticalScroll(rememberScrollState())
                    .testTag("account-settings-${account.id}"),
            ) {
                scope.sections(account.id)
                // Last, and it asks first (P7).
                OutlinedButton(
                    onClick = { confirmRemove = true },
                    modifier = Modifier.padding(horizontal = 16.dp, vertical = 24.dp).testTag("account-remove"),
                ) {
                    Text(stringResource(R.string.accounts_remove_account))
                }
            }
        }
    }
    if (confirmRemove) {
        AlertDialog(
            onDismissRequest = { confirmRemove = false },
            title = { Text(stringResource(R.string.accounts_remove_title, account.email)) },
            text = { Text(stringResource(R.string.accounts_remove_text)) },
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

/**
 * Gives [content] a view model store of its own for one opening of an account's page (#500): lifecycle's
 * `rememberViewModelStoreOwner()` (#518). It is cleared when the page leaves the composition (Back, or
 * after Remove) and kept across a rotation through its parent, so a later page for the same account
 * starts from that account's saved settings. Saved state is per owner, and Hilt's factory and extras
 * come from the activity, so `hiltViewModel` works as before. Keyed by the account, so another
 * account's page never shares it.
 */
@Composable
internal fun PageViewModels(
    accountId: Long,
    content: @Composable () -> Unit,
) {
    if (LocalViewModelStoreOwner.current == null) {
        content()
        return
    }
    key(accountId) {
        val owner = rememberViewModelStoreOwner()
        CompositionLocalProvider(LocalViewModelStoreOwner provides owner) { content() }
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
    val state by viewModel.state.collectAsStateWithLifecycle()
    // Read again each time the page shows, so the count is right after a trip to Rules.
    LaunchedEffect(viewModel) { viewModel.refresh() }
    val context = LocalContext.current
    AccountRowsContent(
        account = account,
        state = state,
        onNotifications = { openNotificationSettings(context, account.id) },
        onOpen = { open(it) },
        signInAgain = { SignInAgainBanner(account, onSignedIn = onChanged) },
        signature = { SignatureSection(account.id) },
        sentCopies = { SaveSentSection(account.id) },
        colour = { AccountColorSection(account.id, onChanged = onChanged) },
        advanced = { AccountAdvancedSection(account.id) },
    )
}

/**
 * The rows of an account's page, in #772's order: the status line, Sign-in, Signature, Notifications,
 * Sent copies, Colour, Rules, Server settings and Advanced. The editable sections come in as slots.
 * Encryption joins them once #824/#529 give it its flag.
 */
@Composable
internal fun AccountRowsContent(
    account: AccountSummary,
    state: AccountPageState,
    onNotifications: () -> Unit,
    onOpen: (AccountSubPage) -> Unit,
    signInAgain: @Composable () -> Unit,
    signature: @Composable () -> Unit,
    sentCopies: @Composable () -> Unit,
    colour: @Composable () -> Unit,
    advanced: @Composable () -> Unit,
) {
    StatusLine(account, state.details?.protocol)
    SignInRow(account, state.details?.signIn, signInAgain)
    signature()
    OpeningRow(
        title = R.string.account_page_notifications_header,
        summary = stringResource(R.string.account_page_notifications_summary),
        tag = "account-notifications",
        onClick = onNotifications,
    )
    sentCopies()
    colour()
    OpeningRow(
        title = R.string.account_page_rules_header,
        summary =
            state.ruleCount?.let { pluralStringResource(R.plurals.account_page_rules_count, it, it) }
                ?: stringResource(R.string.account_page_rules_unknown),
        tag = "account-rules",
        onClick = { onOpen(AccountSubPage.RULES) },
    )
    OpeningRow(
        title = R.string.account_page_server_header,
        summary = stringResource(R.string.account_page_server_summary),
        tag = "account-server",
        onClick = { onOpen(AccountSubPage.SERVER) },
    )
    advanced()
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
        listOfNotNull(kind, status).joinToString(" · "),
        style = MaterialTheme.typography.bodyMedium,
        color =
            if (account.needsSignIn) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp).testTag("account-status"),
    )
}

/**
 * How the account signs in. An OAuth account whose sign-in expired shows #740's Sign in again flow; a
 * password account shows Update password, disabled until #766 lets it change here.
 */
@Composable
private fun SignInRow(
    account: AccountSummary,
    kind: SignInKind?,
    signInAgain: @Composable () -> Unit,
) {
    SectionTitle(R.string.account_page_sign_in_header)
    // needs_sign_in is only ever set for an OAuth account.
    if (account.needsSignIn) {
        signInAgain()
        return
    }
    when (kind) {
        SignInKind.OAUTH -> ListItem(headlineContent = { Text(stringResource(R.string.account_page_sign_in_google)) })
        SignInKind.PASSWORD -> {
            ListItem(headlineContent = { Text(stringResource(R.string.account_page_sign_in_password)) })
            ListItem(
                headlineContent = {
                    Text(
                        stringResource(R.string.account_page_update_password),
                        color = MaterialTheme.colorScheme.onSurface.copy(alpha = DISABLED_ALPHA),
                    )
                },
                supportingContent = { Text(stringResource(R.string.account_page_update_password_later)) },
                modifier = Modifier.semantics { disabled() }.testTag("account-update-password"),
            )
        }
        null -> Unit
    }
}

@Composable
private fun SectionTitle(title: Int) {
    Text(
        text = stringResource(title),
        style = MaterialTheme.typography.titleSmall,
        color = MaterialTheme.colorScheme.primary,
        modifier =
            Modifier
                .padding(start = 16.dp, end = 16.dp, top = 24.dp, bottom = 8.dp)
                .semantics { heading() },
    )
}

/** A row that opens something: its title as a section heading, then what it opens. */
@Composable
private fun OpeningRow(
    title: Int,
    summary: String,
    tag: String,
    onClick: () -> Unit,
) {
    SectionTitle(title)
    ListItem(
        headlineContent = { Text(summary) },
        modifier = Modifier.clickable(onClick = onClick).testTag(tag),
    )
}

private const val DISABLED_ALPHA = 0.38f

/**
 * This account's notification channel in the phone's settings (#775). The channel exists once the account
 * has had a notification; before that, the app's notification settings open instead.
 */
internal fun openNotificationSettings(
    context: Context,
    accountId: Long,
) {
    val manager = context.getSystemService(android.app.NotificationManager::class.java)
    val channel = MailNotifier.channelId(accountId)
    val intent =
        if (manager?.getNotificationChannel(channel) != null) {
            Intent(Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_CHANNEL_ID, channel)
        } else {
            Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
        }.putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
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

        /** Reads the details and the rule count again; the page calls it each time it shows. */
        fun refresh() {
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
            }
        }
    }

/** An account's name, or its address when it has none. */
internal fun accountName(account: AccountSummary): String = account.displayName.ifBlank { account.email }

/** Whether the address is worth showing under the name: not when the name is the address (#396). */
internal fun showsAddressApart(account: AccountSummary): Boolean =
    account.displayName.isNotBlank() && !account.displayName.trim().equals(account.email.trim(), ignoreCase = true)
