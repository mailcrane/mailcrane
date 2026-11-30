package app.mailcrane.settings

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.AccountDetails
import app.mailcrane.core.AccountProtocol
import app.mailcrane.core.ConnectionSecurity
import app.mailcrane.core.ServerConfig
import app.mailcrane.ui.components.MailcraneTopBar

/**
 * One account's servers, read-only (#775, D6): host, port, security and username, as the account was added.
 * Nothing here can be edited, and no password is ever shown (#766): [AccountDetails] carries none.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun ServerSettingsView(
    details: AccountDetails?,
    failed: Boolean,
    onBack: () -> Unit,
) {
    Scaffold(
        topBar = {
            MailcraneTopBar(
                title = { Text(stringResource(R.string.account_page_server_header)) },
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
                .testTag("server-settings"),
        ) {
            when {
                details != null -> ServerDetails(details)
                failed ->
                    Text(
                        stringResource(R.string.account_page_server_failed),
                        modifier = Modifier.padding(16.dp),
                    )
            }
        }
    }
}

@Composable
private fun ServerDetails(details: AccountDetails) {
    Text(
        stringResource(R.string.account_page_server_read_only),
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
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
