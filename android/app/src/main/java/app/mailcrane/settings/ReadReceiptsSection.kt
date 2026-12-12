package app.mailcrane.settings

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.res.stringResource
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.AccountSettingsCore
import app.mailcrane.core.ReceiptPolicy
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

/** An account's "Read receipts" setting (#264): Ask (the default) or Never. Null until read, or if it can't be. */
@HiltViewModel(assistedFactory = ReadReceiptsViewModel.Factory::class)
class ReadReceiptsViewModel
    @AssistedInject
    constructor(
        private val core: AccountSettingsCore,
        @Assisted private val accountId: Long,
    ) : ViewModel() {
        @AssistedFactory
        interface Factory {
            fun create(accountId: Long): ReadReceiptsViewModel
        }

        private val _policy = MutableStateFlow<ReceiptPolicy?>(null)

        /** The account's setting; null hides the row, as one that can't be read has nothing to change. */
        val policy: StateFlow<ReceiptPolicy?> = _policy.asStateFlow()

        init {
            viewModelScope.launch {
                try {
                    _policy.value = core.getReadReceiptPolicy(accountId)
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    // SettingsFailure, or a UniFFI internal error: the row stays hidden, never a crash.
                }
            }
        }

        /** Saved at once; set back if it can't be. */
        fun onChange(policy: ReceiptPolicy) {
            val before = _policy.value ?: return
            if (policy == before) return
            _policy.value = policy
            viewModelScope.launch {
                try {
                    core.setReadReceiptPolicy(accountId, policy)
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    _policy.compareAndSet(policy, before)
                }
            }
        }
    }

/** The "Read receipts" row of account [accountId]'s page (#264). */
@Composable
fun ReadReceiptsSection(
    accountId: Long,
    viewModel: ReadReceiptsViewModel =
        hiltViewModel<ReadReceiptsViewModel, ReadReceiptsViewModel.Factory>(
            key = "read-receipts-$accountId",
            creationCallback = { factory -> factory.create(accountId) },
        ),
) {
    val policy by viewModel.policy.collectAsStateWithLifecycle()
    ReadReceiptsContent(policy ?: return, viewModel::onChange)
}

/** "Read receipts" as one row that opens its choices, as "Save sent messages" does (#1281). */
@Composable
fun ReadReceiptsContent(
    current: ReceiptPolicy,
    onChange: (ReceiptPolicy) -> Unit,
) {
    val options =
        listOf(
            ChoiceOption(
                ReceiptPolicy.ASK,
                stringResource(R.string.settings_read_receipts_ask),
                stringResource(R.string.settings_read_receipts_ask_summary),
            ),
            ChoiceOption(ReceiptPolicy.NEVER, stringResource(R.string.settings_read_receipts_never)),
        )
    ChoiceRow(
        title = stringResource(R.string.settings_read_receipts_header),
        valueLabel = options.firstOrNull { it.value == current }?.label,
        options = options,
        selected = current,
        onSelect = onChange,
    )
}
