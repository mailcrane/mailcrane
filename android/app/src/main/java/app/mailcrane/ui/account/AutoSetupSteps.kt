package app.mailcrane.ui.account

import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.DiscoveredJmapSettings
import app.mailcrane.core.Field
import app.mailcrane.core.JmapSettingsSource
import app.mailcrane.core.ServerConfig
import app.mailcrane.core.SettingsSource
import app.mailcrane.security.SecureWindowWhileShown
import app.mailcrane.ui.components.MailcraneTopBar
import app.mailcrane.ui.theme.outlinedButtonBorder

/** Step one of setup (M1-15): just the address and password. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun EmailStepContent(
    state: ManualSetupUiState,
    actions: ManualSetupActions,
) {
    val enabled = !state.discovering
    StepScaffold {
        Text(
            text = stringResource(R.string.setup_auto_intro),
            style = MaterialTheme.typography.bodyMedium,
        )
        FormField(
            value = state.email,
            onValueChange = actions.onEmailChange,
            label = R.string.setup_email,
            error = state.fieldErrors[Field.EMAIL],
            enabled = enabled,
            keyboardType = KeyboardType.Email,
        )
        if (state.gmail) {
            // Gmail needs Sign in with Google (M3-02): no password is typed here.
            Text(
                text = stringResource(R.string.setup_google_gmail_note),
                style = MaterialTheme.typography.bodyMedium,
            )
            ProgressButton(
                busy = state.checking,
                busyLabel = R.string.setup_google_signing_in,
                label = R.string.setup_google_sign_in,
                onClick = actions.onSignInWithGoogle,
            )
        } else {
            PasswordField(state, actions, enabled)
            Spacer(Modifier.height(8.dp))
            ProgressButton(
                busy = state.discovering,
                busyLabel = R.string.setup_auto_looking,
                label = R.string.setup_auto_continue,
                onClick = actions.onDiscover,
            )
            // Google Workspace on its own domain is found after Continue, from the domain's mail
            // servers, and offered on the next step (#906): no Google button here for everyone else.
        }
        state.error?.let { ErrorCard(it) }
        TextButton(
            onClick = actions.onSetUpManually,
            enabled = enabled,
            modifier = Modifier.fillMaxWidth(),
        ) { Text(stringResource(R.string.setup_auto_manual)) }
    }
}

/** Refusals the confirm step answers by asking for the password again (#998). */
private val PASSWORD_REFUSALS =
    setOf(SetupFailure.AUTH_FAILED, SetupFailure.APP_PASSWORD_REQUIRED, SetupFailure.TOKEN_REQUIRED)

/** Step two: what was found, for the user to confirm before logging in. */
@Composable
internal fun ConfirmStepContent(
    state: ManualSetupUiState,
    actions: ManualSetupActions,
) {
    val found = state.found
    val foundJmap = state.foundJmap
    // JMAP and IMAP both found (#1652): two choices, JMAP first; one alone shows as before, with no choice.
    val choice = found != null && foundJmap != null
    StepScaffold {
        Text(
            text = stringResource(R.string.setup_auto_found_title),
            style = MaterialTheme.typography.titleMedium,
        )
        Column(
            modifier = if (choice) Modifier.selectableGroup() else Modifier,
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            if (foundJmap != null) {
                FoundOption(
                    choice = choice,
                    selected = state.jmap,
                    enabled = !state.checking,
                    onSelect = { actions.onJmapChange(true) },
                ) { JmapSummary(foundJmap, state.email) }
            }
            if (found != null) {
                val source = stringResource(found.source.label(), found.providerName ?: found.sourceDomain)
                // IMAP alone keeps today's layout: where it came from above the card.
                if (!choice) Text(text = source, style = MaterialTheme.typography.bodyMedium)
                FoundOption(
                    choice = choice,
                    selected = !state.jmap,
                    enabled = !state.checking,
                    onSelect = { actions.onJmapChange(false) },
                ) {
                    if (choice) {
                        Text(
                            text = stringResource(R.string.setup_auto_imap_option),
                            style = MaterialTheme.typography.titleSmall,
                        )
                        Text(text = source, style = MaterialTheme.typography.bodyMedium)
                    }
                    ServerSummary(R.string.setup_section_imap, found.imap)
                    ServerSummary(R.string.setup_section_smtp, found.smtp)
                    Column {
                        Text(
                            text = stringResource(R.string.setup_username),
                            style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.primary,
                        )
                        Text(found.username, style = MaterialTheme.typography.bodyLarge)
                    }
                }
            }
        }
        state.error?.let { ErrorCard(it) }
        Spacer(Modifier.height(8.dp))
        // Google handles this mail (a Workspace domain, #906): Sign in with Google first, since many Workspace
        // admins turn app passwords off; an app password stays one tap away. Builds without Google sign-in
        // (debug, #405) keep the password path.
        var appPassword by rememberSaveable(found) { mutableStateOf(false) }
        // Once the password is asked for here, the field stays while the user types (#998): typing fills the
        // password and clears its error, which must not take the field away.
        var passwordAsked by rememberSaveable(found) { mutableStateOf(false) }
        if (found?.handledByGoogle == true && !state.jmap && state.googleSignIn && !appPassword) {
            Text(
                text = stringResource(R.string.setup_google_workspace_note),
                style = MaterialTheme.typography.bodyMedium,
            )
            ProgressButton(
                busy = state.checking,
                busyLabel = R.string.setup_google_signing_in,
                label = R.string.setup_google_sign_in,
                onClick = actions.onSignInWithGoogle,
            )
            TextButton(
                // An app password replaces whatever was typed on step one (#1007 self-review).
                onClick = {
                    appPassword = true
                    passwordAsked = true
                },
                enabled = !state.checking,
                modifier = Modifier.fillMaxWidth(),
            ) { Text(stringResource(R.string.setup_use_app_password)) }
            // The found settings can still be edited from here (#939 review).
            OutlinedButton(
                onClick = actions.onEditSettings,
                enabled = !state.checking,
                modifier = Modifier.fillMaxWidth(),
                border = outlinedButtonBorder(!state.checking),
            ) { Text(stringResource(R.string.setup_auto_edit)) }
        } else {
            // Continue didn't ask for a password where Google sign-in exists (#939 review): ask for it here.
            // Also, in every build, when the server refused the one given or wants an app password (#998).
            val refused = state.error?.failure in PASSWORD_REFUSALS
            val askPassword =
                passwordAsked ||
                    refused ||
                    (state.googleSignIn && (state.password.isEmpty() || state.fieldErrors[Field.PASSWORD] != null))
            if (askPassword) {
                // Set as this composition applies, before the field can take a keystroke (#1007 self-review).
                SideEffect { passwordAsked = true }
                PasswordField(state, actions, enabled = !state.checking)
            }
            ProgressButton(
                busy = state.checking,
                busyLabel = R.string.setup_checking,
                label = R.string.setup_auto_use,
                onClick = actions.onSubmit,
            )
            OutlinedButton(
                onClick = actions.onEditSettings,
                enabled = !state.checking,
                modifier = Modifier.fillMaxWidth(),
                border = outlinedButtonBorder(!state.checking),
            ) { Text(stringResource(R.string.setup_auto_edit)) }
        }
    }
}

/** One set of found settings in a card; a radio button picks it when there is a [choice] (#1652). */
@Composable
private fun FoundOption(
    choice: Boolean,
    selected: Boolean,
    enabled: Boolean,
    onSelect: () -> Unit,
    content: @Composable () -> Unit,
) {
    val pick =
        if (choice) {
            Modifier.selectable(selected = selected, enabled = enabled, role = Role.RadioButton, onClick = onSelect)
        } else {
            Modifier
        }
    Card(modifier = Modifier.fillMaxWidth().then(pick)) {
        Row(modifier = Modifier.padding(16.dp)) {
            if (choice) {
                // The card is the click target; the button only shows the state.
                RadioButton(selected = selected, onClick = null, enabled = enabled)
                Spacer(Modifier.size(12.dp))
            }
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) { content() }
        }
    }
}

/** The JMAP server that was found: the recommended choice, with the host the password will go to. */
@Composable
private fun JmapSummary(
    jmap: DiscoveredJmapSettings,
    email: String,
) {
    Text(stringResource(R.string.setup_auto_jmap_use), style = MaterialTheme.typography.titleSmall)
    val domain = email.trim().substringAfterLast('@')
    val source =
        when (jmap.source) {
            JmapSettingsSource.WELL_KNOWN -> R.string.setup_auto_jmap_source_well_known
            JmapSettingsSource.SRV -> R.string.setup_auto_source_srv
        }
    Text(stringResource(source, domain), style = MaterialTheme.typography.bodyMedium)
    Column {
        Text(
            text = stringResource(R.string.setup_section_jmap),
            style = MaterialTheme.typography.labelMedium,
            color = MaterialTheme.colorScheme.primary,
        )
        Text(jmap.host, style = MaterialTheme.typography.bodyLarge)
    }
}

@Composable
private fun ServerSummary(
    @StringRes title: Int,
    server: ServerConfig,
) {
    Column {
        Text(
            text = stringResource(title),
            style = MaterialTheme.typography.labelMedium,
            color = MaterialTheme.colorScheme.primary,
        )
        Text("${server.host}:${server.port}", style = MaterialTheme.typography.bodyLarge)
        Text(stringResource(server.security.label()), style = MaterialTheme.typography.bodyMedium)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun StepScaffold(content: @Composable () -> Unit) {
    Scaffold(
        topBar = { MailcraneTopBar(title = stringResource(R.string.setup_title)) },
    ) { padding ->
        Column(
            modifier =
                Modifier
                    .fillMaxSize()
                    .padding(padding)
                    .imePadding()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 16.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            content()
            Spacer(Modifier.height(16.dp))
        }
    }
}

@Composable
private fun PasswordField(
    state: ManualSetupUiState,
    actions: ManualSetupActions,
    enabled: Boolean,
) {
    // The password can be shown, so no Recents thumbnail, screenshot or recording while it's here (#2316).
    SecureWindowWhileShown()
    FormField(
        value = state.password,
        onValueChange = actions.onPasswordChange,
        label = passwordLabel(state.jmap),
        error = state.fieldErrors[Field.PASSWORD],
        enabled = enabled,
        keyboardType = KeyboardType.Password,
        imeAction = ImeAction.Done,
        visualTransformation =
            if (state.passwordVisible) VisualTransformation.None else PasswordVisualTransformation(),
        trailing = {
            TextButton(onClick = actions.onTogglePasswordVisible) {
                val label = if (state.passwordVisible) R.string.setup_password_hide else R.string.setup_password_show
                Text(stringResource(label))
            }
        },
    )
    if (state.jmap) JmapTokenHint()
}

@Composable
private fun ProgressButton(
    busy: Boolean,
    @StringRes busyLabel: Int,
    @StringRes label: Int,
    onClick: () -> Unit,
) {
    Button(onClick = onClick, enabled = !busy, modifier = Modifier.fillMaxWidth()) {
        if (busy) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                CircularProgressIndicator(
                    modifier = Modifier.size(18.dp),
                    strokeWidth = 2.dp,
                    color = MaterialTheme.colorScheme.onPrimary,
                )
                Spacer(Modifier.size(12.dp))
                Text(stringResource(busyLabel))
            }
        } else {
            Text(stringResource(label))
        }
    }
}

@StringRes
private fun SettingsSource.label(): Int =
    when (this) {
        SettingsSource.AUTOCONFIG -> R.string.setup_auto_source_autoconfig
        SettingsSource.SRV -> R.string.setup_auto_source_srv
        SettingsSource.MX_AUTOCONFIG -> R.string.setup_auto_source_mx
        SettingsSource.ISPDB -> R.string.setup_auto_source_ispdb
    }
