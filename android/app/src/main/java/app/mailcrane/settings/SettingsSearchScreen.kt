package app.mailcrane.settings

import android.content.Context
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
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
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
import dagger.hilt.android.lifecycle.HiltViewModel
import dagger.hilt.android.qualifiers.ApplicationContext
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import javax.inject.Inject

/** What the search screen shows: the query and its results. */
data class SettingsSearchState(
    val query: String = "",
    val results: List<SettingsSearchResult> = emptyList(),
)

/** Settings search (#772 part 1): finds any setting in [settingsRegistry] and says where it lives. */
@HiltViewModel
class SettingsSearchViewModel
    @Inject
    constructor(
        private val core: MailcraneCore,
        @ApplicationContext private val context: Context,
    ) : ViewModel() {
        private val _state = MutableStateFlow(SettingsSearchState())
        val state: StateFlow<SettingsSearchState> = _state.asStateFlow()

        private var accounts: List<SearchAccount> = emptyList()

        init {
            viewModelScope.launch {
                accounts = core.listAccounts().map { SearchAccount(it.id, it.displayName.ifBlank { it.email }) }
                onQuery(_state.value.query)
            }
        }

        fun onQuery(query: String) {
            _state.value = SettingsSearchState(query, searchSettings(query, accounts, context::getString))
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
            TopAppBar(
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
            if (state.query.isNotBlank() && state.results.isEmpty()) {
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
