package app.mailcrane.settings

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.AccountSettingsCore
import app.mailcrane.core.SenderTrustChanges
import app.mailcrane.core.TrustKind
import app.mailcrane.core.TrustedImageSender
import app.mailcrane.core.TrustedImagesFailure
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

data class TrustedImagesState(
    /** The list was read at least once. */
    val loaded: Boolean = false,
    /** The list couldn't be read. */
    val unreadable: Boolean = false,
    val senders: List<TrustedImageSender> = emptyList(),
    /** The address or domain whose removal last failed, to say so. */
    val removeFailed: String? = null,
)

/** The account's trusted image senders (#555): whose images load without asking. */
@HiltViewModel(assistedFactory = TrustedImageSendersViewModel.Factory::class)
class TrustedImageSendersViewModel
    @AssistedInject
    constructor(
        private val core: AccountSettingsCore,
        private val senderTrust: SenderTrustChanges,
        @Assisted private val accountId: Long,
    ) : ViewModel() {
        @AssistedFactory
        interface Factory {
            fun create(accountId: Long): TrustedImageSendersViewModel
        }

        private val _state = MutableStateFlow(TrustedImagesState())
        val state: StateFlow<TrustedImagesState> = _state.asStateFlow()

        /** Removals in flight: a second tap on the same entry does nothing (#555 self-review). */
        private val removing = mutableSetOf<TrustedImageSender>()

        init {
            viewModelScope.launch { read() }
            viewModelScope.launch {
                // A sender trusted or removed elsewhere (a message's banner): the page reads the list again, which
                // also retries a failed read (#555 review).
                senderTrust.version.drop(1).collect { read() }
            }
        }

        private suspend fun read() {
            try {
                val senders = core.listTrustedImageSenders(accountId)
                _state.update { it.copy(loaded = true, unreadable = false, senders = senders) }
            } catch (_: TrustedImagesFailure) {
                _state.update { it.copy(loaded = true, unreadable = true) }
            }
        }

        /** Stops trusting [sender]: its messages ask before loading images again. */
        fun remove(sender: TrustedImageSender) {
            if (!removing.add(sender)) return
            _state.update { it.copy(removeFailed = null) }
            viewModelScope.launch {
                try {
                    // The removal and the trust refresh are one step, as for the server name (#492 review): an open
                    // message of this sender must stop loading its images at once, even if the page closes mid-save.
                    withContext(NonCancellable) {
                        core.untrustImageSender(accountId, sender.kind, sender.value)
                        senderTrust.changed()
                    }
                    _state.update { s -> s.copy(senders = s.senders.filterNot { it == sender }) }
                } catch (_: TrustedImagesFailure) {
                    _state.update { it.copy(removeFailed = sender.value) }
                } finally {
                    removing.remove(sender)
                }
            }
        }
    }

/** The account page's "Trusted image senders" (#555), for account [accountId]. */
@Composable
fun TrustedImageSendersSection(
    accountId: Long,
    viewModel: TrustedImageSendersViewModel =
        hiltViewModel<TrustedImageSendersViewModel, TrustedImageSendersViewModel.Factory>(
            key = "trusted-images-$accountId",
            creationCallback = { factory -> factory.create(accountId) },
        ),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    if (state.loaded) TrustedImageSendersContent(state, onRemove = viewModel::remove)
}

@Composable
fun TrustedImageSendersContent(
    state: TrustedImagesState,
    onRemove: (TrustedImageSender) -> Unit,
) {
    Column(Modifier.fillMaxWidth().testTag(TRUSTED_IMAGES_TAG)) {
        Text(
            text = stringResource(R.string.settings_trusted_images_header),
            style = MaterialTheme.typography.titleSmall,
            color = MaterialTheme.colorScheme.primary,
            modifier = Modifier.padding(start = 16.dp, end = 16.dp, top = 24.dp, bottom = 4.dp).semantics { heading() },
        )
        Text(
            text = stringResource(R.string.settings_trusted_images_explain),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
        )
        when {
            state.unreadable ->
                Note(stringResource(R.string.settings_trusted_images_unreadable), error = true)
            state.senders.isEmpty() -> Note(stringResource(R.string.settings_trusted_images_empty))
            else -> state.senders.forEach { SenderRow(it, onRemove) }
        }
        state.removeFailed?.let {
            Text(
                text = stringResource(R.string.settings_trusted_images_remove_failed, it),
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.padding(horizontal = 16.dp).semantics { liveRegion = LiveRegionMode.Polite },
            )
        }
    }
}

@Composable
private fun Note(
    text: String,
    error: Boolean = false,
) {
    Text(
        text = text,
        style = MaterialTheme.typography.bodyMedium,
        color = if (error) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
    )
}

@Composable
private fun SenderRow(
    sender: TrustedImageSender,
    onRemove: (TrustedImageSender) -> Unit,
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(start = 16.dp, end = 4.dp),
    ) {
        Column(Modifier.weight(1f).padding(vertical = 8.dp)) {
            Text(sender.value, style = MaterialTheme.typography.bodyLarge)
            Text(
                text =
                    stringResource(
                        when (sender.kind) {
                            TrustKind.ADDRESS -> R.string.settings_trusted_images_address
                            TrustKind.DOMAIN -> R.string.settings_trusted_images_domain
                        },
                    ),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        IconButton(onClick = { onRemove(sender) }) {
            Icon(
                painterResource(R.drawable.ic_mc_close),
                contentDescription = stringResource(R.string.settings_trusted_images_remove, sender.value),
            )
        }
    }
}

/** The section's test tag and its registry key (#555). */
internal const val TRUSTED_IMAGES_TAG = "trusted-images"
internal const val TRUSTED_IMAGES_KEY = "trusted_images"
