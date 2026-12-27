package app.mailcrane.settings

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.AccountSettingsCore
import app.mailcrane.core.RecipientCheckSettings
import app.mailcrane.core.SettingsFailure
import app.mailcrane.settings.groups.GroupScaffold
import app.mailcrane.ui.text.ltrIsolate
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/** The Reply all thresholds offered (#3020): 0 is Never ask, 10 the default. */
internal val REPLY_ALL_THRESHOLDS = listOf(0, 5, 10, 20, 50)

/** Why a domain wasn't added (#3020), said under the field. */
enum class OwnDomainError { NOT_A_DOMAIN, TOO_MANY, NOT_SAVED }

/** The recipient checks page as shown: [settings] null until read; [failed] when it can't be. */
data class RecipientChecksState(
    val settings: RecipientCheckSettings? = null,
    val failed: Boolean = false,
    val input: String = "",
    val error: OwnDomainError? = null,
)

/**
 * An account's recipient checks (#3020): its own domains, whether Compose notes recipients outside them, and how many
 * people a Reply all reaches before the app asks. Each change is saved at once, and set back if it can't be.
 */
@HiltViewModel(assistedFactory = RecipientChecksViewModel.Factory::class)
class RecipientChecksViewModel
    @AssistedInject
    constructor(
        private val core: AccountSettingsCore,
        @Assisted private val accountId: Long,
    ) : ViewModel() {
        @AssistedFactory
        interface Factory {
            fun create(accountId: Long): RecipientChecksViewModel
        }

        private val _state = MutableStateFlow(RecipientChecksState())
        val state: StateFlow<RecipientChecksState> = _state.asStateFlow()

        /**
         * One write at a time, in the order asked, so each edit builds on the one before it and the last tap is the
         * one the database keeps (#3020 reviews).
         */
        private val saving = Mutex()

        /** What the database holds, as last read or saved: a failed write goes back to this, not to the tap before. */
        private var stored: RecipientCheckSettings? = null

        /** The newest switch and threshold taps: only the newest one's write sets the page back on failure. */
        private var noteTap = 0
        private var thresholdTap = 0

        init {
            viewModelScope.launch {
                try {
                    val read = core.getRecipientChecks(accountId)
                    stored = read
                    _state.update { it.copy(settings = read) }
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    // SettingsFailure, or a UniFFI internal error: the row stays hidden, never a crash.
                    _state.update { it.copy(failed = true) }
                }
            }
        }

        fun onInput(text: String) {
            _state.update { it.copy(input = text, error = null) }
        }

        /** Adds the typed domain, cleaned as the core keeps it; a bad one is said under the field and kept there. */
        fun add() {
            val now = _state.value
            val settings = now.settings ?: return
            if (now.input.isBlank()) return
            val domain = core.cleanOwnDomain(now.input)
            if (domain == null) {
                _state.update { it.copy(error = OwnDomainError.NOT_A_DOMAIN) }
                return
            }
            if (settings.ownDomains.any { it.equals(domain, ignoreCase = true) }) {
                _state.update { it.copy(input = "", error = null) }
                return
            }
            save(clearInput = true) { list ->
                if (list.any { it.equals(domain, ignoreCase = true) }) list else list + domain
            }
        }

        fun remove(domain: String) {
            if (_state.value.settings == null) return
            save(clearInput = false) { it - domain }
        }

        /** Back to the default from the account's address: its domain, or none for a free-mail address. */
        fun reset() {
            if (_state.value.settings == null) return
            save(clearInput = false) { null }
        }

        /**
         * Saves [edit] of the list as last saved, in turn: a quick second add or remove waits for the first and
         * applies to its result, so neither is lost. [edit] gives null to go back to the default.
         */
        private fun save(
            clearInput: Boolean,
            edit: (List<String>) -> List<String>?,
        ) {
            viewModelScope.launch {
                saving.withLock {
                    val current = stored ?: return@withLock
                    try {
                        val saved = core.setOwnDomains(accountId, edit(current.ownDomains))
                        // Only the list: the switch and the threshold shown may be taps still waiting their turn.
                        stored =
                            current.copy(ownDomains = saved.ownDomains, ownDomainsDefault = saved.ownDomainsDefault)
                        _state.update {
                            it.copy(
                                settings =
                                    it.settings?.copy(
                                        ownDomains = saved.ownDomains,
                                        ownDomainsDefault = saved.ownDomainsDefault,
                                    ),
                                input = if (clearInput) "" else it.input,
                                error = null,
                            )
                        }
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        val error =
                            when (e) {
                                is SettingsFailure.InvalidDomain -> OwnDomainError.NOT_A_DOMAIN
                                is SettingsFailure.TooManyDomains -> OwnDomainError.TOO_MANY
                                else -> OwnDomainError.NOT_SAVED
                            }
                        _state.update { it.copy(error = error) }
                    }
                }
            }
        }

        fun onOutsideNote(on: Boolean) {
            val shown = _state.value.settings ?: return
            if (shown.outsideNote == on) return
            _state.update { it.copy(settings = it.settings?.copy(outsideNote = on)) }
            val tap = ++noteTap
            write(
                save = { core.setOutsideNote(accountId, on) },
                saved = { it.copy(outsideNote = on) },
                settle = {
                    if (tap == noteTap) {
                        _state.update { s -> s.copy(settings = s.settings?.copy(outsideNote = it.outsideNote)) }
                    }
                },
            )
        }

        fun onThreshold(threshold: Int) {
            val shown = _state.value.settings ?: return
            if (shown.replyAllThreshold.toInt() == threshold) return
            _state.update { it.copy(settings = it.settings?.copy(replyAllThreshold = threshold.toUInt())) }
            val tap = ++thresholdTap
            write(
                save = { core.setReplyAllThreshold(accountId, threshold) },
                saved = { it.copy(replyAllThreshold = threshold.toUInt()) },
                settle = {
                    if (tap == thresholdTap) {
                        _state.update { s ->
                            s.copy(settings = s.settings?.copy(replyAllThreshold = it.replyAllThreshold))
                        }
                    }
                },
            )
        }

        /**
         * Runs [save] in its turn; on success [saved] gives what the database now holds. [settle] then gets that
         * value: the newest tap's write shows it, so a failure sets the page back to what was last saved.
         */
        private fun write(
            save: suspend () -> Unit,
            saved: (RecipientCheckSettings) -> RecipientCheckSettings,
            settle: (RecipientCheckSettings) -> Unit,
        ) {
            viewModelScope.launch {
                saving.withLock {
                    val current = stored ?: return@withLock
                    try {
                        save()
                        stored = saved(current)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        // Not saved: the database still holds `current`.
                    }
                    settle(stored ?: current)
                }
            }
        }
    }

@Composable
private fun recipientChecksViewModel(accountId: Long): RecipientChecksViewModel =
    hiltViewModel<RecipientChecksViewModel, RecipientChecksViewModel.Factory>(
        key = "recipient-checks-$accountId",
        creationCallback = { factory -> factory.create(accountId) },
    )

/** The account page's "Recipient checks" row (#3020): the own domains it checks, or that the note is off. */
@Composable
fun RecipientChecksRow(
    accountId: Long,
    onOpen: () -> Unit,
    viewModel: RecipientChecksViewModel = recipientChecksViewModel(accountId),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    // Unreadable: no row leading to an empty page.
    if (state.failed) return
    RecipientChecksRowContent(state.settings, onOpen)
}

/** The row's summary: nothing until read. */
@Composable
internal fun RecipientChecksRowContent(
    settings: RecipientCheckSettings?,
    onOpen: () -> Unit,
) {
    OpeningRow(
        title = stringResource(R.string.settings_recipient_checks_header),
        summary =
            when {
                settings == null -> ""
                !settings.outsideNote || settings.ownDomains.isEmpty() ->
                    stringResource(R.string.settings_recipient_checks_off)
                else -> settings.ownDomains.joinToString(", ") { ltrIsolate(it) }
            },
        onClick = onOpen,
        modifier = Modifier.testTag("account-recipient-checks"),
    )
}

/** The recipient checks' own page (#3020), opened from the account's page. */
@Composable
fun RecipientChecksScreen(
    accountId: Long,
    onBack: () -> Unit,
    viewModel: RecipientChecksViewModel = recipientChecksViewModel(accountId),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    GroupScaffold(R.string.settings_recipient_checks_header, onBack) {
        RecipientChecksContent(
            state = state,
            onOutsideNote = viewModel::onOutsideNote,
            onInput = viewModel::onInput,
            onAdd = viewModel::add,
            onRemove = viewModel::remove,
            onReset = viewModel::reset,
            onThreshold = viewModel::onThreshold,
        )
    }
}

/** The page's rows: the note's switch, the domain list with its field, and the Reply all threshold. */
@Composable
internal fun RecipientChecksContent(
    state: RecipientChecksState,
    onOutsideNote: (Boolean) -> Unit,
    onInput: (String) -> Unit,
    onAdd: () -> Unit,
    onRemove: (String) -> Unit,
    onReset: () -> Unit,
    onThreshold: (Int) -> Unit,
) {
    if (state.failed) {
        Text(
            stringResource(R.string.settings_recipient_checks_failed),
            color = MaterialTheme.colorScheme.error,
            modifier = Modifier.padding(16.dp).testTag("recipient-checks-failed"),
        )
        return
    }
    val settings = state.settings
    SwitchRow(
        title = R.string.settings_outside_note,
        summary = R.string.settings_outside_note_summary,
        checked = settings?.outsideNote,
        onChange = onOutsideNote,
    )
    SectionHeading(R.string.settings_own_domains_header)
    Text(
        stringResource(R.string.settings_own_domains_summary),
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.padding(horizontal = 16.dp),
    )
    settings?.ownDomains?.let { domains ->
        if (domains.isEmpty()) {
            Text(
                stringResource(R.string.settings_own_domains_none),
                style = MaterialTheme.typography.bodyMedium,
                modifier = Modifier.padding(16.dp).testTag("own-domains-none"),
            )
        }
        domains.forEach { domain ->
            ListItem(
                headlineContent = { Text(ltrIsolate(domain)) },
                trailingContent = {
                    IconButton(onClick = { onRemove(domain) }, modifier = Modifier.testTag("own-domain-remove")) {
                        Icon(
                            painterResource(R.drawable.ic_mc_close),
                            contentDescription =
                                stringResource(
                                    R.string.settings_own_domains_remove,
                                    ltrIsolate(domain),
                                ),
                        )
                    }
                },
                modifier = Modifier.testTag("own-domain"),
            )
        }
    }
    Row(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        OutlinedTextField(
            value = state.input,
            onValueChange = onInput,
            label = { Text(stringResource(R.string.settings_own_domains_add_label)) },
            singleLine = true,
            enabled = settings != null,
            isError = state.error != null,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Done),
            keyboardActions = KeyboardActions(onDone = { onAdd() }),
            modifier = Modifier.weight(1f).testTag("own-domain-input"),
        )
        TextButton(
            onClick = onAdd,
            enabled = settings != null && state.input.isNotBlank(),
            modifier = Modifier.testTag("own-domain-add"),
        ) {
            Text(stringResource(R.string.settings_own_domains_add))
        }
    }
    state.error?.let { error ->
        Text(
            stringResource(
                when (error) {
                    OwnDomainError.NOT_A_DOMAIN -> R.string.settings_own_domains_invalid
                    OwnDomainError.TOO_MANY -> R.string.settings_own_domains_too_many
                    OwnDomainError.NOT_SAVED -> R.string.settings_own_domains_not_saved
                },
            ),
            color = MaterialTheme.colorScheme.error,
            style = MaterialTheme.typography.bodySmall,
            modifier =
                Modifier
                    .padding(horizontal = 16.dp)
                    .semantics { liveRegion = LiveRegionMode.Polite }
                    .testTag("own-domain-error"),
        )
    }
    if (settings != null && !settings.ownDomainsDefault) {
        TextButton(
            onClick = onReset,
            modifier = Modifier.padding(horizontal = 8.dp).testTag("own-domains-reset"),
        ) {
            Text(stringResource(R.string.settings_own_domains_reset))
        }
    }
    SectionHeading(R.string.settings_reply_all_header)
    val never = stringResource(R.string.settings_reply_all_never)
    val options =
        REPLY_ALL_THRESHOLDS.map { n ->
            ChoiceOption(n, if (n == 0) never else pluralStringResource(R.plurals.settings_reply_all_at, n, n))
        }
    val current = settings?.replyAllThreshold?.toInt()
    ChoiceRow(
        title = stringResource(R.string.settings_reply_all_ask),
        valueLabel =
            current?.let { n ->
                options.firstOrNull { it.value == n }?.label
                    ?: pluralStringResource(R.plurals.settings_reply_all_at, n, n)
            },
        options = options,
        selected = current,
        onSelect = onThreshold,
        modifier = Modifier.testTag("reply-all-threshold"),
    )
}
