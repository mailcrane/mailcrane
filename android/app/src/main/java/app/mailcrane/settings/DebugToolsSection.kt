package app.mailcrane.settings

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.debug.COMPOSE_LOAD_HOLD_MS
import app.mailcrane.debug.DebugTools
import app.mailcrane.security.CryptoUi
import app.mailcrane.ui.theme.outlinedButtonBorder
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import javax.inject.Inject

/** Where "Forget downloaded bodies" stands (#1054). */
sealed interface ForgetBodiesState {
    data object Idle : ForgetBodiesState

    /** The confirm dialog is open. */
    data object Confirming : ForgetBodiesState

    data object Working : ForgetBodiesState

    data class Done(
        val count: Int,
    ) : ForgetBodiesState

    data object Failed : ForgetBodiesState
}

/** Where "Load test mail" stands. */
sealed interface TestMailState {
    data object Idle : TestMailState

    data object Loading : TestMailState

    data class Loaded(
        val count: Int,
    ) : TestMailState

    data object Failed : TestMailState
}

/** Where "Load test OpenPGP keys" stands (#1666). */
sealed interface TestKeysState {
    data object Idle : TestKeysState

    data object Loading : TestKeysState

    data class Loaded(
        val count: Int,
    ) : TestKeysState

    data object Failed : TestKeysState
}

@HiltViewModel
class DebugToolsViewModel
    @Inject
    constructor(
        private val tools: DebugTools,
    ) : ViewModel() {
        /** Whether to show the section at all: debug builds only. */
        val available: Boolean get() = tools.available

        private val _state = MutableStateFlow<TestMailState>(TestMailState.Idle)
        val state: StateFlow<TestMailState> = _state.asStateFlow()

        private val _forget = MutableStateFlow<ForgetBodiesState>(ForgetBodiesState.Idle)
        val forget: StateFlow<ForgetBodiesState> = _forget.asStateFlow()

        /**
         * Whether to offer "Load test OpenPGP keys" (#1666): debug builds with the crypto screens on
         * ([CryptoUi.enabled], #529). With them off, loaded keys would open the test mail with no
         * crypto banner to say it was encrypted or signed.
         */
        val pgpKeysAvailable: Boolean get() = tools.available && CryptoUi.enabled

        private val _keys = MutableStateFlow<TestKeysState>(TestKeysState.Idle)
        val keys: StateFlow<TestKeysState> = _keys.asStateFlow()

        /** Whether compose holds back draft, reply and forward loads (#453), as the tools say now (#1144 review). */
        val holdComposeLoads: StateFlow<Boolean> =
            tools.composeLoadHold
                .map { it > 0 }
                .stateIn(viewModelScope, SharingStarted.Eagerly, tools.composeLoadHoldMs > 0)

        /** "Hold compose loads" turned on or off (#453). */
        fun setHoldComposeLoads(on: Boolean) = tools.setComposeLoadHold(on)

        /** "Forget downloaded bodies" tapped: asks first. */
        fun askToForgetBodies() {
            if (!tools.available || _forget.value == ForgetBodiesState.Working) return
            _forget.value = ForgetBodiesState.Confirming
        }

        fun cancelForgetBodies() {
            if (_forget.value == ForgetBodiesState.Confirming) _forget.value = ForgetBodiesState.Idle
        }

        /** Confirmed: forgets every downloaded body of the real accounts (#1054). */
        fun forgetBodies() {
            if (!tools.available || _forget.value != ForgetBodiesState.Confirming) return
            _forget.value = ForgetBodiesState.Working
            viewModelScope.launch {
                _forget.value =
                    try {
                        ForgetBodiesState.Done(tools.forgetBodies())
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        ForgetBodiesState.Failed
                    }
            }
        }

        /** "Load test OpenPGP keys" tapped (#1666). */
        fun loadPgpKeys() {
            if (!pgpKeysAvailable || _keys.value == TestKeysState.Loading) return
            _keys.value = TestKeysState.Loading
            viewModelScope.launch {
                _keys.value =
                    try {
                        TestKeysState.Loaded(tools.loadPgpKeys())
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        TestKeysState.Failed
                    }
            }
        }

        /** Loads the test mail; [onLoaded] runs after a success, to refresh the account list. */
        fun loadFixtures(onLoaded: () -> Unit) {
            if (!tools.available || _state.value == TestMailState.Loading) return
            _state.value = TestMailState.Loading
            viewModelScope.launch {
                _state.value =
                    try {
                        TestMailState.Loaded(tools.loadFixtures()).also { onLoaded() }
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        TestMailState.Failed
                    }
            }
        }
    }

/**
 * "Load test mail" on the first-run screen (#607), for debug builds only: a fresh install reaches the
 * synthetic fixtures without adding an account first, so scripted UI flows (Maestro) and QA can start
 * from them. It never connects to a server. Release builds show nothing: their [DebugTools] is
 * [app.mailcrane.debug.NoDebugTools], which isn't [DebugTools.available].
 */
@Composable
fun WelcomeTestMailButton(
    onAccountsChanged: () -> Unit,
    viewModel: DebugToolsViewModel = hiltViewModel(),
) {
    if (!viewModel.available) return
    val state by viewModel.state.collectAsStateWithLifecycle()
    OutlinedButton(
        onClick = { viewModel.loadFixtures(onAccountsChanged) },
        enabled = state != TestMailState.Loading,
        border = outlinedButtonBorder(enabled = state != TestMailState.Loading),
        modifier = Modifier.padding(top = 8.dp).testTag("welcome-load-test-mail"),
    ) {
        Text(
            stringResource(
                if (state ==
                    TestMailState.Loading
                ) {
                    R.string.settings_load_test_mail_loading
                } else {
                    R.string.settings_load_test_mail
                },
            ),
        )
    }
    if (state == TestMailState.Failed) {
        Text(
            stringResource(R.string.settings_load_test_mail_failed),
            color = MaterialTheme.colorScheme.error,
            modifier = Modifier.padding(top = 4.dp),
        )
    }
}

/**
 * "Debug tools" (#289), shown only in debug builds: "Load test mail", "Load test OpenPGP keys" (#1666), "Forget
 * downloaded bodies" (#1054) and "Hold compose loads" (#453).
 */
@Composable
fun DebugToolsSection(
    onAccountsChanged: () -> Unit,
    viewModel: DebugToolsViewModel = hiltViewModel(),
) {
    if (!viewModel.available) return
    val state by viewModel.state.collectAsStateWithLifecycle()
    Column(Modifier.fillMaxWidth()) {
        SectionHeading(R.string.settings_debug_header)
        ListItem(
            headlineContent = { Text(stringResource(R.string.settings_load_test_mail)) },
            supportingContent = {
                val current = state
                Text(
                    when (current) {
                        TestMailState.Idle -> stringResource(R.string.settings_load_test_mail_summary)
                        TestMailState.Loading -> stringResource(R.string.settings_load_test_mail_loading)
                        is TestMailState.Loaded ->
                            pluralStringResource(R.plurals.settings_load_test_mail_done, current.count, current.count)
                        TestMailState.Failed -> stringResource(R.string.settings_load_test_mail_failed)
                    },
                    color =
                        if (current == TestMailState.Failed) {
                            MaterialTheme.colorScheme.error
                        } else {
                            MaterialTheme.colorScheme.onSurfaceVariant
                        },
                )
            },
            modifier =
                Modifier.clickable(enabled = state != TestMailState.Loading) {
                    viewModel.loadFixtures(onAccountsChanged)
                },
        )
        if (viewModel.pgpKeysAvailable) TestKeysItem(viewModel)
        ForgetBodiesItem(viewModel)
        HoldComposeLoadsItem(viewModel)
    }
}

/** "Load test OpenPGP keys" (#1666): QA reaches the OpenPGP screens with the test mail. */
@Composable
private fun TestKeysItem(viewModel: DebugToolsViewModel) {
    val keys by viewModel.keys.collectAsStateWithLifecycle()
    ListItem(
        headlineContent = { Text(stringResource(R.string.settings_load_test_pgp_keys)) },
        supportingContent = {
            val current = keys
            Text(
                when (current) {
                    TestKeysState.Idle -> stringResource(R.string.settings_load_test_pgp_keys_summary)
                    TestKeysState.Loading -> stringResource(R.string.settings_load_test_pgp_keys_loading)
                    is TestKeysState.Loaded ->
                        pluralStringResource(R.plurals.settings_load_test_pgp_keys_done, current.count, current.count)
                    TestKeysState.Failed -> stringResource(R.string.settings_load_test_pgp_keys_failed)
                },
                color =
                    if (current == TestKeysState.Failed) {
                        MaterialTheme.colorScheme.error
                    } else {
                        MaterialTheme.colorScheme.onSurfaceVariant
                    },
            )
        },
        modifier =
            Modifier
                .clickable(enabled = keys != TestKeysState.Loading) { viewModel.loadPgpKeys() }
                .testTag("settings-load-test-pgp-keys"),
    )
}

/**
 * "Hold compose loads" (#453): opening a draft, a reply or a forward waits a few seconds, so its loading state can
 * be checked.
 */
@Composable
private fun HoldComposeLoadsItem(viewModel: DebugToolsViewModel) {
    val on by viewModel.holdComposeLoads.collectAsStateWithLifecycle()
    ListItem(
        headlineContent = { Text(stringResource(R.string.settings_hold_compose_loads)) },
        supportingContent = {
            val seconds = (COMPOSE_LOAD_HOLD_MS / 1_000).toInt()
            Text(
                pluralStringResource(R.plurals.settings_hold_compose_loads_summary, seconds, seconds),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        },
        trailingContent = { Switch(checked = on, onCheckedChange = null) },
        modifier =
            Modifier
                .toggleable(value = on, role = Role.Switch, onValueChange = viewModel::setHoldComposeLoads)
                .testTag("settings-hold-compose-loads"),
    )
}

/** "Forget downloaded bodies" (#1054), with a confirm dialog: QA reaches a never-downloaded message. */
@Composable
private fun ForgetBodiesItem(viewModel: DebugToolsViewModel) {
    val forget by viewModel.forget.collectAsStateWithLifecycle()
    ListItem(
        headlineContent = { Text(stringResource(R.string.settings_forget_bodies)) },
        supportingContent = {
            val current = forget
            Text(
                when (current) {
                    is ForgetBodiesState.Done ->
                        pluralStringResource(R.plurals.settings_forget_bodies_done, current.count, current.count)
                    ForgetBodiesState.Failed -> stringResource(R.string.settings_forget_bodies_failed)
                    ForgetBodiesState.Working -> stringResource(R.string.settings_forget_bodies_working)
                    else -> stringResource(R.string.settings_forget_bodies_summary)
                },
                color =
                    if (current == ForgetBodiesState.Failed) {
                        MaterialTheme.colorScheme.error
                    } else {
                        MaterialTheme.colorScheme.onSurfaceVariant
                    },
            )
        },
        modifier =
            Modifier
                .clickable(enabled = forget != ForgetBodiesState.Working) { viewModel.askToForgetBodies() }
                .testTag("settings-forget-bodies"),
    )
    if (forget == ForgetBodiesState.Confirming) {
        AlertDialog(
            onDismissRequest = viewModel::cancelForgetBodies,
            title = { Text(stringResource(R.string.settings_forget_bodies_confirm_title)) },
            text = { Text(stringResource(R.string.settings_forget_bodies_confirm_text)) },
            confirmButton = {
                TextButton(onClick = viewModel::forgetBodies) {
                    Text(stringResource(R.string.settings_forget_bodies_confirm))
                }
            },
            dismissButton = {
                TextButton(
                    onClick = viewModel::cancelForgetBodies,
                ) { Text(stringResource(R.string.settings_forget_bodies_cancel)) }
            },
        )
    }
}
