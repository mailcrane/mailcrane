package app.mailcrane.settings

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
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
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.AccountDetails
import app.mailcrane.core.AccountProtocol
import app.mailcrane.core.ConnectionSecurity
import app.mailcrane.core.Field
import app.mailcrane.core.ServerConfig
import app.mailcrane.security.SecureWindowWhileShown
import app.mailcrane.settings.groups.LocalGroupScroll
import app.mailcrane.ui.account.ErrorCard
import app.mailcrane.ui.account.FormField
import app.mailcrane.ui.account.ServerFields
import app.mailcrane.ui.components.MailcraneTopBar
import app.mailcrane.ui.theme.outlinedButtonBorder

/** What the Server settings form can do (#1460); every action defaults to nothing, for previews and tests. */
internal class ServerEditActions(
    val onEdit: () -> Unit = {},
    val onImapHostChange: (String) -> Unit = {},
    val onImapPortChange: (String) -> Unit = {},
    val onImapSecurityChange: (ConnectionSecurity) -> Unit = {},
    val onSmtpHostChange: (String) -> Unit = {},
    val onSmtpPortChange: (String) -> Unit = {},
    val onSmtpSecurityChange: (ConnectionSecurity) -> Unit = {},
    val onPasswordChange: (String) -> Unit = {},
    val onTogglePasswordVisible: () -> Unit = {},
    val onSave: () -> Unit = {},
    val onConfirmNewServer: () -> Unit = {},
    val onKeepEditing: () -> Unit = {},
    val onDiscard: () -> Unit = {},
    /** Back while editing: true when the form handled it (closed, or asked to discard). */
    val onBackInForm: () -> Boolean = { false },
)

/**
 * One account's servers (#775, D6): host, port, security and username. An IMAP account that signs in with a
 * password can change them here (#1460): the core checks the new servers before anything is saved. Other accounts
 * stay read-only, with a line saying why. No password is ever shown or pre-filled (#766, P11): [AccountDetails]
 * carries none, and the form's password is only what was typed. Below the servers, outside the form, comes
 * [advanced]: the authentication server name the account's mail is checked against (#1284).
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ServerSettingsView(
    details: AccountDetails?,
    failed: Boolean,
    onBack: () -> Unit,
    edit: ServerEditState = ServerEditState(),
    actions: ServerEditActions = ServerEditActions(),
    advanced: @Composable () -> Unit = {},
) {
    val back = { if (!actions.onBackInForm()) onBack() }
    BackHandler(enabled = edit.editing) { back() }
    Scaffold(
        topBar = {
            MailcraneTopBar(
                title = stringResource(R.string.account_page_server_header),
                navigationIcon = {
                    IconButton(onClick = back) {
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
        // As wide as the other settings screens, centred on a wide screen (#1283, #1777 review). The scroll is
        // provided as a group screen's is, so a field Search highlighted stays in view as the servers load.
        CompositionLocalProvider(LocalGroupScroll provides scroll) {
            SettingsList(padding, scroll, Modifier.testTag("server-settings")) {
                when {
                    edit.editing && edit.original != null -> EditForm(edit.original, edit, actions)
                    details != null -> ServerDetails(details, edit.saved, actions.onEdit)
                    failed ->
                        Text(
                            stringResource(R.string.account_page_server_failed),
                            modifier = Modifier.padding(16.dp),
                        )
                }
                if (!edit.editing) advanced()
            }
        }
    }
    if (edit.confirmingDiscard) {
        AlertDialog(
            onDismissRequest = actions.onKeepEditing,
            title = { Text(stringResource(R.string.account_page_server_discard_title)) },
            text = { Text(stringResource(R.string.account_page_server_discard_text)) },
            confirmButton = {
                TextButton(onClick = actions.onDiscard, modifier = Modifier.testTag("server-discard")) {
                    Text(stringResource(R.string.account_page_server_discard))
                }
            },
            dismissButton = {
                TextButton(onClick = actions.onKeepEditing) {
                    Text(stringResource(R.string.account_page_server_keep_editing))
                }
            },
        )
    }
    if (edit.confirmingNewServer) {
        AlertDialog(
            onDismissRequest = actions.onKeepEditing,
            title = { Text(stringResource(R.string.account_page_server_new_title)) },
            text = { Text(stringResource(R.string.account_page_server_new_text)) },
            confirmButton = {
                TextButton(onClick = actions.onConfirmNewServer, modifier = Modifier.testTag("server-new-confirm")) {
                    Text(stringResource(R.string.account_page_server_check_save))
                }
            },
            dismissButton = {
                TextButton(onClick = actions.onKeepEditing) {
                    Text(stringResource(R.string.account_page_server_keep_editing))
                }
            },
        )
    }
}

@Composable
private fun ServerDetails(
    details: AccountDetails,
    saved: Boolean,
    onEdit: () -> Unit,
) {
    val locked = details.serversLocked()
    if (saved) {
        Text(
            stringResource(R.string.account_page_server_saved),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.primary,
            modifier =
                Modifier
                    .padding(horizontal = 16.dp, vertical = 8.dp)
                    .semantics { liveRegion = LiveRegionMode.Polite }
                    .testTag("server-saved"),
        )
    }
    Text(
        stringResource(locked?.reason() ?: R.string.account_page_server_editable),
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp).testTag("server-note"),
    )
    ServerGroup(
        title =
            when (details.protocol) {
                AccountProtocol.IMAP -> R.string.account_page_server_incoming_imap
                AccountProtocol.JMAP -> R.string.account_page_server_incoming_jmap
            },
        server = details.incoming,
        username = details.username,
    )
    details.outgoing?.let { ServerGroup(R.string.account_page_server_outgoing, it, details.username) }
    if (locked == null) {
        OutlinedButton(
            onClick = onEdit,
            border = outlinedButtonBorder(),
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 24.dp).testTag("server-edit"),
        ) { Text(stringResource(R.string.account_page_server_edit)) }
    }
}

private fun ServersLocked.reason(): Int =
    when (this) {
        ServersLocked.OAUTH -> R.string.account_page_server_read_only_oauth
        ServersLocked.JMAP -> R.string.account_page_server_read_only
        ServersLocked.LOCAL -> R.string.account_page_server_read_only_local
    }

/** The edit form: both servers, the username as it is, a password when needed, and Check and save. */
@Composable
private fun EditForm(
    original: AccountDetails,
    state: ServerEditState,
    actions: ServerEditActions,
) {
    val enabled = !state.checking
    Column(
        Modifier.padding(horizontal = 16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        FormTitle(R.string.account_page_server_incoming_imap)
        ServerFields(
            host = state.imapHost,
            port = state.imapPort,
            security = state.imapSecurity,
            hostError = state.fieldErrors[Field.IMAP_HOST],
            portError = state.fieldErrors[Field.IMAP_PORT],
            enabled = enabled,
            onHostChange = actions.onImapHostChange,
            onPortChange = actions.onImapPortChange,
            onSecurityChange = actions.onImapSecurityChange,
        )
        FormTitle(R.string.account_page_server_outgoing)
        ServerFields(
            host = state.smtpHost,
            port = state.smtpPort,
            security = state.smtpSecurity,
            hostError = state.fieldErrors[Field.SMTP_HOST],
            portError = state.fieldErrors[Field.SMTP_PORT],
            enabled = enabled,
            onHostChange = actions.onSmtpHostChange,
            onPortChange = actions.onSmtpPortChange,
            onSecurityChange = actions.onSmtpSecurityChange,
        )
        FormTitle(R.string.setup_section_sign_in)
        // Not editable: another login name would be another account.
        ListItem(
            overlineContent = { Text(stringResource(R.string.account_page_server_username)) },
            headlineContent = { Text(original.username) },
            modifier = Modifier.semantics(mergeDescendants = true) {},
        )
        Text(
            stringResource(
                if (state.hostChanged) {
                    R.string.account_page_server_password_needed
                } else {
                    R.string.account_page_server_password_optional
                },
            ),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.testTag("server-password-note"),
        )
        // The password can be shown, so no Recents thumbnail, screenshot or recording while it's here (#2316).
        SecureWindowWhileShown()
        FormField(
            value = state.password,
            onValueChange = actions.onPasswordChange,
            label = R.string.setup_password,
            error = state.fieldErrors[Field.PASSWORD],
            enabled = enabled,
            modifier = Modifier.fillMaxWidth().testTag("server-password"),
            keyboardType = KeyboardType.Password,
            imeAction = ImeAction.Done,
            visualTransformation =
                if (state.passwordVisible) VisualTransformation.None else PasswordVisualTransformation(),
            trailing = {
                TextButton(onClick = actions.onTogglePasswordVisible) {
                    val label =
                        if (state.passwordVisible) R.string.setup_password_hide else R.string.setup_password_show
                    Text(stringResource(label))
                }
            },
        )
        state.error?.let { ErrorCard(it) }
        Button(
            onClick = actions.onSave,
            enabled = enabled,
            modifier = Modifier.fillMaxWidth().padding(top = 8.dp).testTag("server-save"),
        ) {
            if (state.checking) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(18.dp),
                        strokeWidth = 2.dp,
                        color = MaterialTheme.colorScheme.onPrimary,
                    )
                    Spacer(Modifier.size(12.dp))
                    Text(stringResource(R.string.setup_checking))
                }
            } else {
                Text(stringResource(R.string.account_page_server_check_save))
            }
        }
        Spacer(Modifier.size(16.dp))
    }
}

@Composable
private fun FormTitle(title: Int) {
    Text(
        text = stringResource(title),
        style = MaterialTheme.typography.titleSmall,
        color = MaterialTheme.colorScheme.primary,
        modifier = Modifier.padding(top = 16.dp).semantics { heading() },
    )
}

@Composable
private fun ServerGroup(
    title: Int,
    server: ServerConfig,
    username: String,
) {
    Text(
        text = stringResource(title),
        style = MaterialTheme.typography.titleSmall,
        color = MaterialTheme.colorScheme.primary,
        modifier = Modifier.padding(start = 16.dp, end = 16.dp, top = 24.dp, bottom = 8.dp).semantics { heading() },
    )
    Field(R.string.account_page_server_host, server.host)
    Field(R.string.account_page_server_port, server.port.toString())
    Field(R.string.account_page_server_security, stringResource(securityLabel(server.security)))
    Field(R.string.account_page_server_username, username)
}

/** A label and its value, as plain text: nothing to tap or type. */
@Composable
private fun Field(
    label: Int,
    value: String,
) {
    ListItem(
        overlineContent = { Text(stringResource(label)) },
        headlineContent = { Text(value) },
        modifier = Modifier.semantics(mergeDescendants = true) {},
    )
}

internal fun securityLabel(security: ConnectionSecurity): Int =
    when (security) {
        ConnectionSecurity.TLS -> R.string.account_page_security_tls
        ConnectionSecurity.START_TLS -> R.string.account_page_security_starttls
    }
