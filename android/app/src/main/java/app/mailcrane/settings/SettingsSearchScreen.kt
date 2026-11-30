package app.mailcrane.settings

import android.content.Context
import android.os.Build
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.MailcraneCore
import app.mailcrane.ui.components.MailcraneTopBar
import dagger.hilt.android.lifecycle.HiltViewModel
import dagger.hilt.android.qualifiers.ApplicationContext
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import javax.inject.Inject

/** What the search screen shows: the query, its results, and whether the accounts have been read. */
data class SettingsSearchState(
    val query: String = "",
    val results: List<SettingsSearchResult> = emptyList(),
    /** False until the accounts are read: "No settings match" waits for them (#816 review). */
    val loaded: Boolean = false,
)

/** Settings search (#772 part 1): finds any setting in [settingsRegistry] and says where it lives. */
@HiltViewModel
class SettingsSearchViewModel
    @Inject
    constructor(
        private val core: MailcraneCore,
        private val settings: AppSettings,
        @ApplicationContext private val context: Context,
    ) : ViewModel() {
        private val _state = MutableStateFlow(SettingsSearchState())
        val state: StateFlow<SettingsSearchState> = _state.asStateFlow()

        private var accounts: List<SearchAccount> = emptyList()
        private var shown = SettingsShown(sdk = Build.VERSION.SDK_INT)
        private var loaded = false

        init {
            viewModelScope.launch {
                val listed =
                    try {
                        core.listAccounts()
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        // Never crash over the account names (#816 review): search the app settings alone.
                        emptyList()
                    }
                accounts = searchAccountNames(listed.map { Triple(it.id, it.displayName, it.email) })
                shown =
                    SettingsShown(
                        sdk = Build.VERSION.SDK_INT,
                        appLockOn = settings.appLockEnabled.first(),
                        notificationsOn = settings.notificationsEnabled.first(),
                        accountCount = listed.size,
                    )
                loaded = true
                onQuery(_state.value.query)
            }
        }

        fun onQuery(query: String) {
            _state.value =
                SettingsSearchState(query, searchSettings(query, accounts, context::getString, shown), loaded)
        }
    }

/**
 * The settings search screen. It doesn't navigate itself: [onOpen] gets the screen, the setting's key and, for
 * an account setting, the account (part 2 wires it).
 */
@Composable
fun SettingsSearchScreen(
    onOpen: (SettingsScreenId, String, Long?) -> Unit,
    onBack: () -> Unit,
    viewModel: SettingsSearchViewModel = hiltViewModel(),
) {
    // Each opening starts empty: the view model outlives the screen, and typing would add to the last query
    // (#873 QA). Saveable, so a rotation keeps what's being typed.
    var started by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        if (!started) {
            viewModel.onQuery("")
            started = true
        }
    }
    val state by viewModel.state.collectAsStateWithLifecycle()
    SettingsSearchContent(state, viewModel::onQuery, onOpen, onBack)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SettingsSearchContent(
    state: SettingsSearchState,
    onQuery: (String) -> Unit,
    onOpen: (SettingsScreenId, String, Long?) -> Unit,
    onBack: () -> Unit,
) {
    Scaffold(
        topBar = {
            MailcraneTopBar(
                title = {
                    TextField(
                        value = state.query,
                        onValueChange = onQuery,
                        placeholder = { Text(stringResource(R.string.search_settings_hint)) },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                },
                navigationIcon = {
                    IconButton(onClick = onBack) {
                        Icon(
                            painterResource(R.drawable.ic_mc_back),
                            contentDescription = stringResource(R.string.settings_back),
                        )
                    }
                },
            )
        },
    ) { padding ->
        Column(Modifier.fillMaxSize().padding(padding)) {
            if (state.loaded && state.query.isNotBlank() && state.results.isEmpty()) {
                Text(
                    stringResource(R.string.search_settings_none),
                    style = MaterialTheme.typography.bodyLarge,
                    modifier = Modifier.padding(16.dp),
                )
            }
            LazyColumn {
                items(state.results, key = { "${it.entry.key}-${it.accountId}" }) { result ->
                    val description =
                        stringResource(R.string.search_result_description, result.title, result.breadcrumb)
                    // TalkBack reads "<title>, in <breadcrumb>" as one node, and can still activate it (P8).
                    ListItem(
                        headlineContent = { Text(result.title, Modifier.clearAndSetSemantics {}) },
                        supportingContent = { Text(result.breadcrumb, Modifier.clearAndSetSemantics {}) },
                        modifier =
                            Modifier
                                .clickable { onOpen(result.entry.screen, result.entry.key, result.accountId) }
                                .semantics { contentDescription = description },
                    )
                }
            }
        }
    }
}
