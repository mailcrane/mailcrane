package app.mailcrane.settings

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.AccountSettingsCore
import app.mailcrane.core.AccountSignature
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.SaveSentSetting
import app.mailcrane.core.SettingsFailure
import app.mailcrane.settings.groups.GroupScaffold
import app.mailcrane.ui.components.AccountDot
import app.mailcrane.ui.components.tabMovesFocus
import dagger.assisted.Assisted
import dagger.assisted.AssistedFactory
import dagger.assisted.AssistedInject
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** How the last save of the signature went. */
enum class SaveStatus { NONE, SAVED, TOO_LONG, FAILED }

/** Why a sender name wasn't saved (#1284), as the core said. */
enum class NameError { INVALID_CHARACTERS, TOO_LONG, FAILED }

data class SignatureState(
    val loaded: Boolean = false,
    val text: String = "",
    val enabled: Boolean = true,
    /** What is saved, to tell whether there are unsaved changes. */
    val saved: AccountSignature? = null,
    val status: SaveStatus = SaveStatus.NONE,
    /** "Save sent messages to the Sent folder"; null until loaded. */
    val saveSent: SaveSentSetting? = null,
    /** The marker colour (M4-20); null until loaded. */
    val color: AccountColorState? = null,
    /**
     * The sender name as last saved here (#1284), or null when it wasn't changed on this page: the page then shows
     * the account's as listed.
     */
    val savedName: String? = null,
    /** Why the last sender name wasn't saved, or null. */
    val nameError: NameError? = null,
    /** A sender name is being saved: Save waits for it, so a second tap can't send another (#1777 review). */
    val savingName: Boolean = false,
    /**
     * The Your name dialog is open. Kept here rather than in the composition, so a save that finishes while the
     * screen is rebuilt (a rotation) still closes the dialog it came from (#1777 review). Not kept across the
     * process being killed in the background: the page then comes back with the dialog closed.
     */
    val nameDialogOpen: Boolean = false,
    /** The settings couldn't be read: the Signature row is hidden, as the section was before #1284. */
    val loadFailed: Boolean = false,
) {
    val dirty: Boolean get() = loaded && saved != AccountSignature(text, enabled)
}

/** The account's marker colour: the one chosen ([chosen], null for automatic) and the automatic one. */
data class AccountColorState(
    val chosen: Int?,
    val automatic: Int,
) {
    /** The colour the account shows. */
    val shown: Int get() = chosen ?: automatic
}

/** The signature setting of one account. */
@HiltViewModel(assistedFactory = AccountSettingsViewModel.Factory::class)
class AccountSettingsViewModel
    @AssistedInject
    constructor(
        private val core: AccountSettingsCore,
        @Assisted private val accountId: Long,
    ) : ViewModel() {
        @AssistedFactory
        interface Factory {
            fun create(accountId: Long): AccountSettingsViewModel
        }

        private val _state = MutableStateFlow(SignatureState())
        val state: StateFlow<SignatureState> = _state.asStateFlow()

        /**
         * Which opening of the name dialog is showing (#1777 review): a save started in an earlier one neither closes
         * this one nor shows its refusal here.
         */
        private var nameDialog = 0

        init {
            viewModelScope.launch {
                try {
                    val saved = core.getSignature(accountId)
                    val saveSent = core.getSaveSent(accountId)
                    val color =
                        AccountColorState(core.getAccountColor(accountId), core.automaticAccountColor(accountId))
                    _state.update {
                        SignatureState(
                            loaded = true,
                            text = saved.text,
                            enabled = saved.enabled,
                            saved = saved,
                            saveSent = saveSent,
                            color = color,
                        )
                    }
                } catch (_: SettingsFailure) {
                    // Nothing to edit; the Signature row stays hidden rather than opening an empty page.
                    _state.update { it.copy(loadFailed = true) }
                }
            }
        }

        /** Saved at once; there's nothing to type. */
        fun onSaveSentChange(setting: SaveSentSetting) {
            val before = _state.value.saveSent
            _state.update { it.copy(saveSent = setting) }
            viewModelScope.launch {
                try {
                    core.setSaveSent(accountId, setting)
                } catch (_: SettingsFailure) {
                    _state.update { it.copy(saveSent = before) }
                }
            }
        }

        /**
         * Chooses the marker colour ([color] 0-7, or null for automatic), saved at once. [onSaved] runs
         * once it is saved, so lists showing the account can load it again.
         */
        fun onColorChange(
            color: Int?,
            onSaved: () -> Unit = {},
        ) {
            val before = _state.value.color ?: return
            if (before.chosen == color) return
            _state.update { it.copy(color = before.copy(chosen = color)) }
            viewModelScope.launch {
                try {
                    // Saved and announced together, even if the page closes meanwhile (#492 review).
                    withContext(NonCancellable) {
                        core.setAccountColor(accountId, color)
                        onSaved()
                    }
                } catch (_: SettingsFailure) {
                    _state.update { it.copy(color = before) }
                }
            }
        }

        /**
         * Saves [name] as the sender name (#1284). [onSaved] runs once it is saved, so the page title and the lists
         * showing the account load it again. Only the dialog the save came from closes: one opened since stays open.
         * A refused name sets [SignatureState.nameError], in that dialog only, and changes nothing.
         */
        fun saveDisplayName(
            name: String,
            onSaved: () -> Unit = {},
        ) {
            if (_state.value.savingName) return
            val dialog = nameDialog
            _state.update { it.copy(savingName = true) }
            viewModelScope.launch {
                val error =
                    try {
                        // Saved and announced together, even if the page closes meanwhile (as the colour, #492 review).
                        withContext(NonCancellable) {
                            val saved = core.setDisplayName(accountId, name)
                            // Closes the dialog it came from; one opened since stays open.
                            val sameDialog = dialog == nameDialog
                            _state.update {
                                it.copy(
                                    savedName = saved,
                                    nameError = null,
                                    savingName = false,
                                    nameDialogOpen = it.nameDialogOpen && !sameDialog,
                                )
                            }
                            onSaved()
                        }
                        null
                    } catch (_: SettingsFailure.InvalidName) {
                        NameError.INVALID_CHARACTERS
                    } catch (_: SettingsFailure.NameTooLong) {
                        NameError.TOO_LONG
                    } catch (_: SettingsFailure) {
                        NameError.FAILED
                    }
                if (error != null) {
                    val shown = error.takeIf { dialog == nameDialog }
                    _state.update { it.copy(nameError = shown ?: it.nameError, savingName = false) }
                }
            }
        }

        /** Opens the name dialog: a save still running belongs to the one before (#1777 review). */
        fun openNameDialog() = nameDialogChanged(open = true)

        /** Closes the name dialog without saving. */
        fun closeNameDialog() = nameDialogChanged(open = false)

        private fun nameDialogChanged(open: Boolean) {
            nameDialog++
            _state.update { it.copy(nameError = null, nameDialogOpen = open) }
        }

        /** The name dialog's text changed: its last error no longer applies. */
        fun clearNameError() = _state.update { it.copy(nameError = null) }

        fun onTextChange(text: String) = _state.update { it.copy(text = text, status = SaveStatus.NONE) }

        fun onEnabledChange(enabled: Boolean) = _state.update { it.copy(enabled = enabled, status = SaveStatus.NONE) }

        fun save() {
            val current = _state.value
            if (!current.dirty) return
            val signature = AccountSignature(current.text, current.enabled)
            viewModelScope.launch {
                val status =
                    try {
                        core.setSignature(accountId, signature)
                        SaveStatus.SAVED
                    } catch (_: SettingsFailure.TooLong) {
                        SaveStatus.TOO_LONG
                    } catch (_: SettingsFailure) {
                        SaveStatus.FAILED
                    }
                _state.update {
                    if (status == SaveStatus.SAVED) {
                        it.copy(saved = signature, status = status)
                    } else {
                        it.copy(status = status)
                    }
                }
            }
        }
    }

/** The "Save sent messages" choice of the settings screen, for account [accountId]. */
@Composable
fun SaveSentSection(
    accountId: Long,
    viewModel: AccountSettingsViewModel =
        hiltViewModel<AccountSettingsViewModel, AccountSettingsViewModel.Factory>(
            key = "account-settings-$accountId",
            creationCallback = { factory -> factory.create(accountId) },
        ),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val current = state.saveSent ?: return
    SaveSentContent(current, viewModel::onSaveSentChange)
}

/** "Save sent messages to the Sent folder" as one row that opens its three choices (#1281). */
@Composable
fun SaveSentContent(
    current: SaveSentSetting,
    onChange: (SaveSentSetting) -> Unit,
) {
    val options =
        SAVE_SENT_OPTIONS.map { (setting, label, summary) ->
            ChoiceOption(setting, stringResource(label), summary?.let { stringResource(it) })
        }
    ChoiceRow(
        title = stringResource(R.string.settings_save_sent_header),
        valueLabel = options.firstOrNull { it.value == current }?.label,
        options = options,
        selected = current,
        onSelect = onChange,
    )
}

private val SAVE_SENT_OPTIONS =
    listOf(
        Triple(SaveSentSetting.AUTOMATIC, R.string.settings_save_sent_auto, R.string.settings_save_sent_auto_summary),
        Triple(SaveSentSetting.ON, R.string.settings_save_sent_on, null),
        Triple(SaveSentSetting.OFF, R.string.settings_save_sent_off, null),
    )

/**
 * Your name on the account's page (#1284): the sender name new mail from this account carries, or "Not set". A
 * tap opens [DisplayNameDialog]; a saved name also reloads the accounts ([onChanged]), so the page title, the
 * drawer and the lists show it.
 */
@Composable
fun DisplayNameSection(
    account: AccountSummary,
    onChanged: () -> Unit = {},
    /** A JMAP account, whose server identities may carry names of their own that win over this one. */
    jmap: Boolean = false,
    viewModel: AccountSettingsViewModel =
        hiltViewModel<AccountSettingsViewModel, AccountSettingsViewModel.Factory>(
            key = "account-settings-${account.id}",
            creationCallback = { factory -> factory.create(account.id) },
        ),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    // What this page saved, until the reloaded account says the same.
    val name = state.savedName ?: account.displayName
    // A save or refusal that comes back after the last dialog closed doesn't belong to the next one.
    DisplayNameRowContent(name, onClick = viewModel::openNameDialog)
    if (state.nameDialogOpen) {
        DisplayNameDialog(
            current = withoutBidiOverrides(name),
            error = state.nameError,
            jmap = jmap,
            saving = state.savingName,
            onEdit = viewModel::clearNameError,
            onSave = { typed ->
                if (typed.trim() == name) {
                    // Nothing changed: a name stored before the length limit still closes without a refusal.
                    viewModel.closeNameDialog()
                } else {
                    viewModel.saveDisplayName(typed, onSaved = onChanged)
                }
            },
            onDismiss = viewModel::closeNameDialog,
        )
    }
}

/**
 * [name] without bidi overrides, embeddings and isolates (U+202A–U+202E, U+2066–U+2069), which the core refuses since
 * #1775: a name stored before then opens in the dialog without them, so Save stores it clean rather than being refused
 * for characters the user can't see. Direction marks are kept.
 */
internal fun withoutBidiOverrides(name: String): String =
    name.filterNot { it in '\u202A'..'\u202E' || it in '\u2066'..'\u2069' }

/** The Your name row: the name, or "Not set" when the account sends with its address alone. */
@Composable
fun DisplayNameRowContent(
    name: String,
    onClick: () -> Unit,
) {
    ListItem(
        headlineContent = { Text(stringResource(R.string.account_page_name_header)) },
        supportingContent = {
            // Wraps rather than ellipsizes, so a long name is read whole at 200 % (#1338).
            Text(name.ifBlank { stringResource(R.string.account_page_name_not_set) })
        },
        // Opens a dialog on this page, so no chevron (#1283: a chevron opens a screen).
        modifier = Modifier.clickable(role = Role.Button, onClick = onClick).testTag("account-name"),
    )
}

/**
 * Edits the sender name (#1284): prefilled with [current], kept across a rotation, with the core's refusal under the
 * field. Save hands the text to the core, which trims and checks it; Cancel changes nothing.
 */
@Composable
fun DisplayNameDialog(
    current: String,
    error: NameError?,
    jmap: Boolean = false,
    /** A save is running: Save waits for it. */
    saving: Boolean = false,
    onEdit: () -> Unit,
    onSave: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    // Starts again from a name saved while it was open (a save from the dialog before), so Save without an edit
    // can't put the old one back (#1777 self-review).
    var typed by rememberSaveable(current) { mutableStateOf(current) }
    val message =
        when (error) {
            null -> null
            NameError.INVALID_CHARACTERS -> R.string.account_name_invalid
            NameError.TOO_LONG -> R.string.account_name_too_long
            NameError.FAILED -> R.string.account_name_failed
        }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.account_page_name_header)) },
        text = {
            Column {
                OutlinedTextField(
                    value = typed,
                    onValueChange = {
                        typed = it
                        onEdit()
                    },
                    label = { Text(stringResource(R.string.account_name_field)) },
                    singleLine = true,
                    isError = message != null,
                    supportingText =
                        message?.let {
                            {
                                Text(
                                    stringResource(it),
                                    modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                                )
                            }
                        },
                    modifier = Modifier.fillMaxWidth().testTag("account-name-field"),
                )
                // The lead's decision on #1284: mail already queued keeps the name it was built with.
                Text(
                    stringResource(R.string.account_name_help),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(top = 8.dp),
                )
                if (jmap) {
                    // A JMAP identity's own name wins over the account's (compose/identity.rs, sender).
                    Text(
                        stringResource(R.string.account_name_help_jmap),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(top = 8.dp).testTag("account-name-jmap"),
                    )
                }
            }
        },
        confirmButton = {
            TextButton(
                onClick = { onSave(typed) },
                enabled = !saving,
                modifier = Modifier.testTag("account-name-save"),
            ) {
                Text(stringResource(R.string.account_name_save))
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(stringResource(R.string.account_name_cancel)) }
        },
    )
}

/** The Signature row on the account's page (#1284): On or Off, opening the signature's own page. */
@Composable
fun SignatureRow(
    accountId: Long,
    onOpen: () -> Unit,
    viewModel: AccountSettingsViewModel =
        hiltViewModel<AccountSettingsViewModel, AccountSettingsViewModel.Factory>(
            key = "account-settings-$accountId",
            creationCallback = { factory -> factory.create(accountId) },
        ),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    // Unreadable: no row leading to an empty page.
    if (state.loadFailed) return
    // As saved, not as typed: the row says what new mail gets.
    SignatureRowContent(state.saved?.enabled, onOpen)
}

/** The Signature row: "On" or "Off", nothing until read (#921). */
@Composable
fun SignatureRowContent(
    enabled: Boolean?,
    onOpen: () -> Unit,
) {
    OpeningRow(
        title = stringResource(R.string.settings_signature_header),
        summary =
            when (enabled) {
                null -> ""
                true -> stringResource(R.string.account_page_signature_on)
                false -> stringResource(R.string.account_page_signature_off)
            },
        onClick = onOpen,
        modifier = Modifier.testTag("account-signature"),
    )
}

/** The signature's own page (#1284), opened from the account's page: the switch, the text and Save. */
@Composable
fun SignatureScreen(
    accountId: Long,
    onBack: () -> Unit,
) {
    GroupScaffold(R.string.settings_signature_header, onBack) {
        SignatureSection(accountId)
    }
}

/** The signature's switch, text and Save, for account [accountId]. */
@Composable
fun SignatureSection(
    accountId: Long,
    viewModel: AccountSettingsViewModel =
        hiltViewModel<AccountSettingsViewModel, AccountSettingsViewModel.Factory>(
            key = "account-settings-$accountId",
            creationCallback = { factory -> factory.create(accountId) },
        ),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    // Unreadable: said, rather than an empty page Search or an early tap opened (#1777 review).
    if (state.loadFailed) {
        Text(
            stringResource(R.string.account_signature_unreadable),
            modifier = Modifier.padding(16.dp).testTag("signature-unreadable"),
        )
    }
    if (state.loaded) {
        SignatureContent(
            state = state,
            onTextChange = viewModel::onTextChange,
            onEnabledChange = viewModel::onEnabledChange,
            onSave = viewModel::save,
        )
    }
}

@Composable
fun SignatureContent(
    state: SignatureState,
    onTextChange: (String) -> Unit,
    onEnabledChange: (Boolean) -> Unit,
    onSave: () -> Unit,
) {
    Column(Modifier.fillMaxWidth()) {
        ListItem(
            trailingContent = { Switch(checked = state.enabled, onCheckedChange = null) },
            modifier = Modifier.toggleable(value = state.enabled, role = Role.Switch, onValueChange = onEnabledChange),
        ) {
            Text(stringResource(R.string.settings_signature_enabled))
        }
        OutlinedTextField(
            value = state.text,
            onValueChange = onTextChange,
            label = { Text(stringResource(R.string.settings_signature_field)) },
            minLines = 3,
            // Tab goes on to the next control instead of typing a tab (#1381). Where it lands while Save is disabled
            // varies between runs: #1779.
            modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp).tabMovesFocus(),
        )
        Button(
            onClick = onSave,
            enabled = state.dirty,
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
        ) {
            Text(stringResource(R.string.settings_signature_save))
        }
        val status =
            when (state.status) {
                SaveStatus.NONE -> null
                SaveStatus.SAVED -> R.string.settings_signature_saved
                SaveStatus.TOO_LONG -> R.string.settings_signature_too_long
                SaveStatus.FAILED -> R.string.settings_signature_failed
            }
        if (status != null) {
            Text(
                text = stringResource(status),
                color =
                    if (state.status == SaveStatus.SAVED) {
                        MaterialTheme.colorScheme.onSurfaceVariant
                    } else {
                        MaterialTheme.colorScheme.error
                    },
                modifier = Modifier.padding(horizontal = 16.dp).semantics { liveRegion = LiveRegionMode.Polite },
            )
        }
    }
}

/** The account colour choice of the settings screen (M4-20), for account [accountId]. */
@Composable
fun AccountColorSection(
    accountId: Long,
    onChanged: () -> Unit = {},
    viewModel: AccountSettingsViewModel =
        hiltViewModel<AccountSettingsViewModel, AccountSettingsViewModel.Factory>(
            key = "account-settings-$accountId",
            creationCallback = { factory -> factory.create(accountId) },
        ),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    val color = state.color ?: return
    AccountColorContent(color) { viewModel.onColorChange(it, onChanged) }
}

/**
 * The account colour as one row (#1281): the chosen colour's dot and name, or "Automatic" with the dot it picked.
 * Its list offers "Automatic", then one row per marker colour, each with its dot and named after its colour, so
 * the colour is never the only cue (P8).
 */
@Composable
fun AccountColorContent(
    state: AccountColorState,
    onChange: (Int?) -> Unit,
) {
    val auto =
        ChoiceOption(
            value = ColorChoice(null),
            label = stringResource(R.string.settings_account_color_auto),
            summary = stringResource(R.string.settings_account_color_auto_summary),
            graphic = { AccountDot(state.automatic, size = 16.dp) },
        )
    val swatches =
        ACCOUNT_COLOR_NAMES.mapIndexed { index, name ->
            ChoiceOption(
                value = ColorChoice(index),
                label = stringResource(name),
                graphic = { AccountDot(index, size = 16.dp) },
            )
        }
    val options = listOf(auto) + swatches
    val selected = ColorChoice(state.chosen)
    // A stored colour outside the palette is named after the colour it's drawn in (accountMarkerColor wraps it),
    // and the list shows nothing chosen.
    val drawnAs = state.chosen?.let { stringResource(ACCOUNT_COLOR_NAMES[Math.floorMod(it, ACCOUNT_COLOR_NAMES.size)]) }
    ChoiceRow(
        title = stringResource(R.string.settings_account_color_header),
        valueLabel = options.firstOrNull { it.value == selected }?.label ?: drawnAs,
        options = options,
        selected = selected,
        onSelect = { onChange(it.index) },
    )
}

/** A choice of account colour: a palette [index], or null for automatic. */
private data class ColorChoice(
    val index: Int?,
)

/** Names of the marker colours, in palette order (see accountMarkerColor). */
private val ACCOUNT_COLOR_NAMES =
    listOf(
        R.string.account_color_blue,
        R.string.account_color_pink,
        R.string.account_color_green,
        R.string.account_color_orange,
        R.string.account_color_purple,
        R.string.account_color_teal,
        R.string.account_color_red,
        R.string.account_color_brown,
    )
