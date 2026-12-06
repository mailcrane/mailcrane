package app.mailcrane.settings

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.res.stringResource
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.ui.text.isolate
import app.mailcrane.ui.text.ltrIsolate
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import javax.inject.Inject

/** Settings → "Open the app on" (M4-16). */
@HiltViewModel
class StartViewSettingsViewModel
    @Inject
    constructor(
        private val settings: AppSettings,
    ) : ViewModel() {
        /** Null until the setting is read, so no choice shows before the stored one (#581). */
        val startView: StateFlow<StartView?> =
            settings.startView.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), null)

        fun setStartView(view: StartView) {
            viewModelScope.launch { settings.setStartView(view) }
        }
    }

@Composable
fun StartViewSection(
    accounts: List<AccountSummary>,
    viewModel: StartViewSettingsViewModel = hiltViewModel(),
) {
    val current by viewModel.startView.collectAsStateWithLifecycle()
    StartViewContent(accounts, current, viewModel::setStartView)
}

/** The choices offered: the Unified Inbox (with two or more accounts), each account's inbox, and Last used. */
internal fun startViewChoices(accounts: List<AccountSummary>): List<StartView> =
    buildList {
        if (accounts.size > 1) add(StartView.Unified)
        accounts.forEach { add(StartView.Account(it.id)) }
        add(StartView.Last)
    }

@Composable
internal fun StartViewContent(
    accounts: List<AccountSummary>,
    /**
     * Null until the setting is read: then the row shows no value and a tap opens nothing (#581). The row stays at
     * full colour, so it doesn't flash grey on every visit (#684 review).
     */
    current: StartView?,
    onChange: (StartView) -> Unit,
) {
    val options =
        startViewChoices(accounts).map { choice ->
            ChoiceOption(
                choice,
                when (choice) {
                    StartView.Unified -> stringResource(R.string.all_inboxes)
                    StartView.Last -> stringResource(R.string.start_view_last)
                    is StartView.Account ->
                        stringResource(
                            R.string.start_view_account,
                            ltrIsolate(accounts.firstOrNull { it.id == choice.accountId }?.email.orEmpty()),
                        )
                },
            )
        }
    // A setting for an account that no longer exists (or the Unified Inbox with one account left) reads as Last
    // used, which the app falls back to; the list then shows nothing chosen, as it isn't one of the choices.
    val shown = options.firstOrNull { it.value == current }?.label ?: stringResource(R.string.start_view_last)
    ChoiceRow(
        title = stringResource(R.string.settings_start_view),
        valueLabel = shown,
        options = options,
        selected = current,
        onSelect = onChange,
    )
}
