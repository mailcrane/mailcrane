package app.mailcrane.settings

import android.content.ActivityNotFoundException
import android.content.Intent
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy
import androidx.fragment.app.FragmentActivity
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.PgpKeyEntry
import app.mailcrane.core.PgpKeySource
import app.mailcrane.core.PgpPeerKey
import app.mailcrane.core.PgpProtection
import app.mailcrane.core.PgpSecretKind
import app.mailcrane.core.PgpSecretState
import app.mailcrane.security.DeviceAuth
import app.mailcrane.security.SecureWindowWhileShown
import app.mailcrane.ui.components.MailcraneTopBar
import app.mailcrane.ui.message.groupedFingerprint
import app.mailcrane.ui.message.spokenFingerprint
import app.mailcrane.ui.theme.outlinedButtonBorder
import java.util.Locale

internal const val PGP_SCREEN_TAG = "pgp-keys"

/** The view model store of one opening of the keys screen: a new opening starts from the list again. */
internal const val PGP_KEYS_PAGE = "pgp-keys-page"
internal const val PGP_CREATE_TAG = "pgp-create"
internal const val PGP_IMPORT_TAG = "pgp-import"
internal const val PGP_KEY_ROW_TAG = "pgp-key"
internal const val PGP_PEER_ROW_TAG = "pgp-peer"
internal const val PGP_FINGERPRINT_TAG = "pgp-fingerprint"
internal const val PGP_SAVE_PUBLIC_TAG = "pgp-save-public"
internal const val PGP_SHARE_PUBLIC_TAG = "pgp-share-public"
internal const val PGP_EXPORT_SECRET_TAG = "pgp-export-secret"
internal const val PGP_DELETE_TAG = "pgp-delete"
internal const val PGP_ACKNOWLEDGE_TAG = "pgp-acknowledge"
internal const val PGP_REMOVE_UNUSABLE_TAG = "pgp-remove-unusable"
internal const val PGP_MORE_PEERS_TAG = "pgp-more-peers"
internal const val PGP_CONFIRM_TAG = "pgp-confirm"

/**
 * Settings › Advanced › OpenPGP keys (#529 part a): the account's own keys (create, import, export, delete), the
 * public keys imported from files, and the contacts' keys, shown only behind the crypto flag. Files come from and go
 * to the system picker (no storage permission); a key that needs the screen lock asks for the device unlock first.
 */
@Composable
internal fun PgpKeysScreen(
    accounts: List<AccountSummary>,
    onBack: () -> Unit,
    viewModel: PgpKeysViewModel = hiltViewModel(),
) {
    val state by viewModel.state.collectAsStateWithLifecycle()
    // Again once a dialog or call ends: the account can't change under one, so a change that came meanwhile (the
    // account removed) is applied then.
    val idle = state.dialog == null && !state.busy
    LaunchedEffect(viewModel, accounts, idle) { viewModel.setAccounts(accounts) }
    val context = LocalContext.current
    val picker =
        rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
            uri?.let(viewModel::filePicked)
        }
    val saver =
        rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument(PGP_SAVE_MIME)) { uri ->
            viewModel.saveTo(uri)
        }
    // Which requests were already acted on: a rotation brings the same request back, and must not open it twice.
    var savedSeq by rememberSaveable { mutableLongStateOf(0L) }
    LaunchedEffect(state.save) {
        val save = state.save ?: return@LaunchedEffect
        if (save.seq == savedSeq) return@LaunchedEffect
        savedSeq = save.seq
        try {
            saver.launch(save.fileName)
        } catch (_: ActivityNotFoundException) {
            viewModel.noFileApp(saving = true)
        }
    }
    val shareTitle = stringResource(R.string.pgp_share_title)
    LaunchedEffect(state.share) {
        val share = state.share ?: return@LaunchedEffect
        val send =
            Intent(Intent.ACTION_SEND)
                .setType("text/plain")
                .putExtra(Intent.EXTRA_TEXT, share.armored)
        try {
            context.startActivity(Intent.createChooser(send, shareTitle))
            viewModel.shareShown(share)
        } catch (_: RuntimeException) {
            // No app to share with, or the system refused the intent (TransactionTooLargeException): never a crash.
            viewModel.shareFailed(share)
        }
    }
    val unlockTitle = stringResource(R.string.pgp_unlock_title)
    var authSeq by rememberSaveable { mutableLongStateOf(0L) }
    LaunchedEffect(state.auth) {
        val auth = state.auth ?: return@LaunchedEffect
        if (auth.seq == authSeq) return@LaunchedEffect
        authSeq = auth.seq
        val activity = context as? FragmentActivity
        if (activity == null || !DeviceAuth.available(context)) {
            viewModel.authUnavailable()
            return@LaunchedEffect
        }
        viewModel.appLock.beginAuthentication()
        DeviceAuth.prompt(activity, unlockTitle) { ok ->
            viewModel.appLock.endAuthentication(ok)
            viewModel.authDone(ok)
        }
    }
    PgpKeysContent(
        state = state,
        accounts = accounts,
        onBack = onBack,
        actions =
            PgpActions(
                selectAccount = viewModel::selectAccount,
                retry = viewModel::retry,
                create = viewModel::askCreate,
                pick = {
                    try {
                        picker.launch(PGP_FILE_TYPES)
                    } catch (_: ActivityNotFoundException) {
                        viewModel.noFileApp(saving = false)
                    }
                },
                savePublic = viewModel::savePublic,
                sharePublic = viewModel::sharePublic,
                exportSecret = viewModel::askExportSecret,
                delete = viewModel::askDelete,
                removeUnusable = viewModel::askRemoveUnusable,
                acknowledge = viewModel::acknowledge,
                morePeers = viewModel::morePeers,
                retryPeers = viewModel::retryPeers,
                confirmCreate = viewModel::confirmCreate,
                import = viewModel::import,
                confirmExportSecret = viewModel::exportSecret,
                confirmDelete = viewModel::confirmDelete,
                confirmRemoveUnusable = viewModel::confirmRemoveUnusable,
                cancelDialog = viewModel::cancelDialog,
                errorShown = viewModel::errorShown,
                noticeShown = viewModel::noticeShown,
            ),
    )
}

/** What the screen's controls do: the view model's calls, or a test's. */
internal data class PgpActions(
    val selectAccount: (Long) -> Unit = {},
    val retry: () -> Unit = {},
    val create: () -> Unit = {},
    val pick: () -> Unit = {},
    val savePublic: (PgpKeyEntry) -> Unit = {},
    val sharePublic: (PgpKeyEntry) -> Unit = {},
    val exportSecret: (PgpKeyEntry) -> Unit = {},
    val delete: (PgpKeyEntry) -> Unit = {},
    val removeUnusable: () -> Unit = {},
    val acknowledge: (PgpPeerKey) -> Unit = {},
    val morePeers: () -> Unit = {},
    val retryPeers: () -> Unit = {},
    val confirmCreate: () -> Unit = {},
    val import: (String) -> Unit = {},
    val confirmExportSecret: (String, String) -> Unit = { _, _ -> },
    val confirmDelete: () -> Unit = {},
    val confirmRemoveUnusable: () -> Unit = {},
    val cancelDialog: () -> Unit = {},
    val errorShown: () -> Unit = {},
    val noticeShown: (PgpNotice) -> Unit = {},
)

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun PgpKeysContent(
    state: PgpKeysState,
    accounts: List<AccountSummary>,
    onBack: () -> Unit,
    actions: PgpActions,
    nowSeconds: Long = System.currentTimeMillis() / 1000,
) {
    val snackbar = remember { SnackbarHostState() }
    val notice = state.notice
    val noticeText =
        when (notice?.kind) {
            null -> null
            PgpNotice.Kind.Created -> stringResource(R.string.pgp_created)
            PgpNotice.Kind.Imported -> pluralStringResource(R.plurals.pgp_imported, notice.count, notice.count)
            PgpNotice.Kind.Deleted -> stringResource(R.string.pgp_deleted)
            PgpNotice.Kind.Saved -> stringResource(R.string.pgp_saved)
            PgpNotice.Kind.RemovedUnusable ->
                pluralStringResource(R.plurals.pgp_removed_unusable, notice.count, notice.count)
            PgpNotice.Kind.Acknowledged -> stringResource(R.string.pgp_acknowledged)
            PgpNotice.Kind.ChangedAgain -> stringResource(R.string.pgp_changed_again)
        }
    LaunchedEffect(notice) {
        if (notice == null || noticeText == null) return@LaunchedEffect
        snackbar.showSnackbar(noticeText)
        actions.noticeShown(notice)
    }
    val idle = !state.busy && state.dialog == null
    Scaffold(
        snackbarHost = { SnackbarHost(snackbar) },
        topBar = {
            MailcraneTopBar(
                title = stringResource(R.string.pgp_keys_title),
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
        SettingsList(padding, rememberScrollState(), Modifier.testTag(PGP_SCREEN_TAG)) {
            if (state.testKeysOnly) PgpNote(stringResource(R.string.pgp_test_keys_only))
            if (accounts.size > 1) {
                ChoiceRow(
                    title = stringResource(R.string.pgp_account),
                    valueLabel = accounts.firstOrNull { it.id == state.accountId }?.email,
                    options = accounts.map { ChoiceOption(it.id, it.email) },
                    selected = state.accountId,
                    onSelect = actions.selectAccount,
                    enabled = idle,
                )
            }
            val keys = state.keys
            when {
                accounts.isEmpty() || state.accountId == null -> PgpNote(stringResource(R.string.pgp_no_account))
                keys == null && state.loadFailed -> PgpLoadFailed(R.string.pgp_list_failed, actions.retry)
                keys == null -> PgpNote(stringResource(R.string.pgp_loading))
                else -> {
                    if (state.loadFailed) PgpLoadFailed(R.string.pgp_list_failed, actions.retry)
                    if (state.unusable > 0) UnusableKeys(state.unusable, idle, actions.removeUnusable)
                    PgpHeading(R.string.pgp_my_keys)
                    val mine = state.myKeys()
                    if (mine.isEmpty()) PgpNote(stringResource(R.string.pgp_my_keys_empty))
                    mine.forEach { key ->
                        KeyRow(key, nowSeconds, idle, actions)
                        HorizontalDivider()
                    }
                    FlowRow(
                        Modifier.fillMaxWidth().padding(16.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Button(onClick = actions.create, enabled = idle, modifier = Modifier.testTag(PGP_CREATE_TAG)) {
                            Text(stringResource(R.string.pgp_create))
                        }
                        OutlinedButton(
                            onClick = actions.pick,
                            enabled = idle,
                            modifier = Modifier.testTag(PGP_IMPORT_TAG),
                            border = outlinedButtonBorder(enabled = idle),
                        ) { Text(stringResource(R.string.pgp_import)) }
                    }
                    val imported = state.importedPublicKeys()
                    if (imported.isNotEmpty()) {
                        PgpHeading(R.string.pgp_imported_keys)
                        imported.forEach { key ->
                            KeyRow(key, nowSeconds, idle, actions)
                            HorizontalDivider()
                        }
                    }
                    PeerKeys(state, nowSeconds, idle, actions)
                }
            }
        }
    }
    PgpDialogs(state, actions)
}

@Composable
private fun PeerKeys(
    state: PgpKeysState,
    nowSeconds: Long,
    idle: Boolean,
    actions: PgpActions,
) {
    PgpHeading(R.string.pgp_contacts_keys)
    val peers = state.peers
    when {
        peers == null && state.peersFailed -> PgpLoadFailed(R.string.pgp_contacts_failed, actions.retryPeers)
        peers == null -> PgpNote(stringResource(R.string.pgp_loading))
        else -> {
            if (peers.isEmpty()) PgpNote(stringResource(R.string.pgp_contacts_empty))
            peers.forEach { peer ->
                PeerRow(peer, nowSeconds, idle, actions)
                HorizontalDivider()
            }
            if (state.peersFailed) PgpLoadFailed(R.string.pgp_contacts_failed, actions.retryPeers)
            if (state.peersMore) {
                TextButton(
                    onClick = actions.morePeers,
                    enabled = !state.peersLoading,
                    modifier = Modifier.padding(horizontal = 8.dp).testTag(PGP_MORE_PEERS_TAG),
                ) { Text(stringResource(R.string.pgp_contacts_more)) }
            }
        }
    }
}

/**
 * One of the user's keys, or a public key they imported: its address, dates and what it can do, read by TalkBack as
 * one line, then its fingerprint (read group by group), then its actions. Expiry and revocation are said in words,
 * not by colour alone.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun KeyRow(
    key: PgpKeyEntry,
    nowSeconds: Long,
    idle: Boolean,
    actions: PgpActions,
) {
    val title = pgpKeyTitle(key.addresses, key.primaryUserId)
    val lines =
        buildList {
            val dates = pgpDatesText(key.createdAt, key.expiresAt, nowSeconds)
            add(KeyLine(dates, warn = isExpired(key.expiresAt, nowSeconds)))
            add(KeyLine(stringResource(pgpSourceText(key.source))))
            if (key.revoked) add(KeyLine(stringResource(R.string.pgp_key_revoked), warn = true))
            if (!key.readable) add(KeyLine(stringResource(R.string.pgp_key_unreadable), warn = true))
            if (key.secret == PgpSecretState.UNAVAILABLE) {
                add(KeyLine(stringResource(R.string.pgp_key_unavailable), warn = true))
            }
            if (key.secret == PgpSecretState.PRESENT && key.protection == PgpProtection.SCREEN_LOCK) {
                add(KeyLine(stringResource(R.string.pgp_key_screen_lock)))
            }
            if (!key.canEncrypt) add(KeyLine(stringResource(R.string.pgp_key_cant_encrypt)))
            if (key.secret != PgpSecretState.NONE && !key.canSign) {
                add(KeyLine(stringResource(R.string.pgp_key_cant_sign)))
            }
        }
    Column(Modifier.fillMaxWidth().testTag(PGP_KEY_ROW_TAG)) {
        KeySummary(title, lines)
        if (key.fingerprint.isNotEmpty()) PgpFingerprint(key.fingerprint, Modifier.padding(horizontal = 16.dp))
        FlowRow(Modifier.fillMaxWidth().padding(horizontal = 8.dp)) {
            TextButton(
                onClick = { actions.savePublic(key) },
                enabled = idle,
                modifier = Modifier.testTag(PGP_SAVE_PUBLIC_TAG),
            ) { Text(stringResource(R.string.pgp_save_public)) }
            TextButton(
                onClick = { actions.sharePublic(key) },
                enabled = idle,
                modifier = Modifier.testTag(PGP_SHARE_PUBLIC_TAG),
            ) { Text(stringResource(R.string.pgp_share_public)) }
            if (key.secret == PgpSecretState.PRESENT) {
                TextButton(
                    onClick = { actions.exportSecret(key) },
                    enabled = idle,
                    modifier = Modifier.testTag(PGP_EXPORT_SECRET_TAG),
                ) { Text(stringResource(R.string.pgp_export_secret)) }
            }
            val deleteSpoken = stringResource(R.string.pgp_delete_spoken, title)
            TextButton(
                onClick = { actions.delete(key) },
                enabled = idle,
                modifier = Modifier.testTag(PGP_DELETE_TAG).semantics { contentDescription = deleteSpoken },
            ) { Text(stringResource(R.string.pgp_delete)) }
        }
    }
}

/** A contact's key, from their mail (Autocrypt) or passed on in someone else's: the key-change mark first. */
@Composable
private fun PeerRow(
    peer: PgpPeerKey,
    nowSeconds: Long,
    idle: Boolean,
    actions: PgpActions,
) {
    val locale = LocalConfiguration.current.locales[0]
    val changedAt = peer.keyChangedAt
    val lines =
        buildList {
            if (changedAt != null) {
                add(KeyLine(stringResource(R.string.pgp_key_changed, pgpDate(changedAt, locale)), warn = true))
            }
            if (peer.readable) {
                val dates = pgpDatesText(peer.createdAt, peer.expiresAt, nowSeconds)
                add(KeyLine(dates, warn = isExpired(peer.expiresAt, nowSeconds)))
            } else {
                add(KeyLine(stringResource(R.string.pgp_key_unreadable), warn = true))
            }
            add(KeyLine(stringResource(pgpSourceText(peer.source))))
            if (peer.revoked) add(KeyLine(stringResource(R.string.pgp_key_revoked), warn = true))
            if (peer.readable && !peer.canEncrypt) add(KeyLine(stringResource(R.string.pgp_key_cant_encrypt)))
        }
    Column(Modifier.fillMaxWidth().testTag(PGP_PEER_ROW_TAG)) {
        KeySummary(peer.addr, lines)
        if (peer.fingerprint.isNotEmpty()) PgpFingerprint(peer.fingerprint, Modifier.padding(horizontal = 16.dp))
        if (changedAt != null) {
            Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp)) {
                TextButton(
                    onClick = { actions.acknowledge(peer) },
                    enabled = idle,
                    modifier = Modifier.testTag(PGP_ACKNOWLEDGE_TAG),
                ) { Text(stringResource(R.string.pgp_acknowledge)) }
            }
        }
    }
}

/** One line under a key's name; [warn] draws it in the error colour (expired, revoked, changed, unusable). */
private data class KeyLine(
    val text: String,
    val warn: Boolean = false,
)

/** A key's name and its lines, read by TalkBack as one: "<address>, <dates>, <source>, …". */
@Composable
private fun KeySummary(
    title: String,
    lines: List<KeyLine>,
) {
    val spoken = (listOf(title) + lines.map { it.text }).joinToString(", ")
    Column(
        Modifier
            .fillMaxWidth()
            .clearAndSetSemantics { contentDescription = spoken }
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Text(title, style = MaterialTheme.typography.titleMedium)
        lines.forEach { line ->
            Text(
                line.text,
                style = MaterialTheme.typography.bodyMedium,
                color =
                    if (line.warn) {
                        MaterialTheme.colorScheme.error
                    } else {
                        MaterialTheme.colorScheme.onSurfaceVariant
                    },
            )
        }
    }
}

/**
 * A fingerprint in groups of 4 in a monospace font, which TalkBack reads one group at a time (#529): "Fingerprint:
 * ABCD, 1234, …", never as one long word.
 */
@Composable
internal fun PgpFingerprint(
    hex: String,
    modifier: Modifier = Modifier,
) {
    val spoken = stringResource(R.string.pgp_fingerprint_label_spoken, spokenFingerprint(hex))
    Column(
        modifier
            .fillMaxWidth()
            .testTag(PGP_FINGERPRINT_TAG)
            .clearAndSetSemantics { contentDescription = spoken },
    ) {
        Text(
            stringResource(R.string.pgp_fingerprint),
            style = MaterialTheme.typography.labelMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Text(groupedFingerprint(hex), style = MaterialTheme.typography.bodyMedium, fontFamily = FontFamily.Monospace)
    }
}

@Composable
private fun UnusableKeys(
    count: Int,
    idle: Boolean,
    onRemove: () -> Unit,
) {
    Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            pluralStringResource(R.plurals.pgp_unusable_count, count, count),
            style = MaterialTheme.typography.titleSmall,
            color = MaterialTheme.colorScheme.error,
        )
        Text(
            stringResource(R.string.pgp_unusable_explain),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        OutlinedButton(
            onClick = onRemove,
            enabled = idle,
            modifier = Modifier.testTag(PGP_REMOVE_UNUSABLE_TAG),
            border = outlinedButtonBorder(enabled = idle),
        ) {
            Text(stringResource(R.string.pgp_unusable_remove))
        }
    }
}

@Composable
private fun PgpHeading(text: Int) {
    Text(
        stringResource(text),
        style = MaterialTheme.typography.titleSmall,
        color = MaterialTheme.colorScheme.primary,
        modifier = Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 16.dp).semantics { heading() },
    )
}

@Composable
private fun PgpNote(text: String) {
    Text(
        text,
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.fillMaxWidth().padding(16.dp),
    )
}

@Composable
private fun PgpLoadFailed(
    text: Int,
    retry: () -> Unit,
) {
    Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(
            stringResource(text),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.error,
            modifier = Modifier.weight(1f),
        )
        TextButton(onClick = retry) { Text(stringResource(R.string.pgp_retry)) }
    }
}

/** The open dialog, and a failure's. */
@Composable
private fun PgpDialogs(
    state: PgpKeysState,
    actions: PgpActions,
) {
    when (val dialog = state.dialog) {
        null -> Unit
        is PgpDialog.Create ->
            PgpConfirmDialog(
                title = stringResource(R.string.pgp_create_title, dialog.address),
                text = stringResource(R.string.pgp_create_text),
                confirm = stringResource(R.string.pgp_create_button),
                busy = state.busy,
                onConfirm = actions.confirmCreate,
                onCancel = actions.cancelDialog,
            )
        is PgpDialog.Import -> PgpImportDialog(dialog, state.busy, actions.import, actions.cancelDialog)
        is PgpDialog.ExportSecret ->
            PgpExportSecretDialog(dialog, state.busy, actions.confirmExportSecret, actions.cancelDialog)
        is PgpDialog.Delete ->
            PgpConfirmDialog(
                title =
                    stringResource(
                        R.string.pgp_delete_title,
                        pgpKeyTitle(dialog.key.addresses, dialog.key.primaryUserId),
                    ),
                text =
                    stringResource(
                        if (dialog.key.secret == PgpSecretState.NONE) {
                            R.string.pgp_delete_text_public
                        } else {
                            R.string.pgp_delete_text_secret
                        },
                    ),
                confirm = stringResource(R.string.pgp_delete),
                busy = state.busy,
                onConfirm = actions.confirmDelete,
                onCancel = actions.cancelDialog,
            )
        is PgpDialog.RemoveUnusable ->
            PgpConfirmDialog(
                title = stringResource(R.string.pgp_unusable_confirm_title),
                text = stringResource(R.string.pgp_unusable_confirm_text),
                confirm = stringResource(R.string.pgp_remove),
                busy = state.busy,
                onConfirm = actions.confirmRemoveUnusable,
                onCancel = actions.cancelDialog,
            )
    }
    state.error?.let { error ->
        AlertDialog(
            onDismissRequest = actions.errorShown,
            title = { Text(stringResource(error.title)) },
            text = { Text(stringResource(error.text)) },
            confirmButton = { TextButton(onClick = actions.errorShown) { Text(stringResource(R.string.pgp_ok)) } },
        )
    }
}

/** A yes-or-no dialog whose confirm button names what it does; Cancel is the safe default. */
@Composable
private fun PgpConfirmDialog(
    title: String,
    text: String,
    confirm: String,
    busy: Boolean,
    onConfirm: () -> Unit,
    onCancel: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = { if (!busy) onCancel() },
        title = { Text(title) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(text)
                if (busy) PgpWorking()
            }
        },
        confirmButton = {
            TextButton(onClick = onConfirm, enabled = !busy, modifier = Modifier.testTag(PGP_CONFIRM_TAG)) {
                Text(confirm)
            }
        },
        dismissButton = {
            TextButton(onClick = onCancel, enabled = !busy) { Text(stringResource(R.string.pgp_cancel)) }
        },
    )
}

/** A key's name in a list: its first address, "and n more" for the others; with none, its user id or "No address". */
@Composable
internal fun pgpKeyTitle(
    addresses: List<String>,
    primaryUserId: String?,
): String {
    val first =
        addresses.firstOrNull()
            ?: return primaryUserId?.takeIf { it.isNotBlank() } ?: stringResource(R.string.pgp_key_no_address)
    val more = addresses.size - 1
    return if (more > 0) pluralStringResource(R.plurals.pgp_key_title_more, more, first, more) else first
}

private fun isExpired(
    expiresAt: Long?,
    nowSeconds: Long,
): Boolean = expiresAt != null && expiresAt <= nowSeconds

/** "Created 12 Dec 2026 · Expires 12 Dec 2029", or "· Expired …", or "· Doesn't expire". */
@Composable
private fun pgpDatesText(
    createdAt: Long,
    expiresAt: Long?,
    nowSeconds: Long,
): String {
    val locale: Locale = LocalConfiguration.current.locales[0]
    val created = stringResource(R.string.pgp_key_created, pgpDate(createdAt, locale))
    val expiry =
        when {
            expiresAt == null -> stringResource(R.string.pgp_key_no_expiry)
            expiresAt <= nowSeconds -> stringResource(R.string.pgp_key_expired, pgpDate(expiresAt, locale))
            else -> stringResource(R.string.pgp_key_expires, pgpDate(expiresAt, locale))
        }
    return stringResource(R.string.pgp_key_dates, created, expiry)
}

/** A date in the phone's medium style, in its time zone (as the S/MIME screen's). */
internal fun pgpDate(
    seconds: Long,
    locale: Locale,
): String = smimeDate(seconds, locale = locale)

/** Where a key came from, in words. */
internal fun pgpSourceText(source: PgpKeySource): Int =
    when (source) {
        PgpKeySource.MINE -> R.string.pgp_source_mine
        PgpKeySource.IMPORTED -> R.string.pgp_source_imported
        PgpKeySource.AUTOCRYPT -> R.string.pgp_source_autocrypt
        PgpKeySource.GOSSIP -> R.string.pgp_source_gossip
    }

internal const val PGP_PASSPHRASE_TAG = "pgp-passphrase"
internal const val PGP_REPEAT_TAG = "pgp-passphrase-repeat"

/**
 * The picked file's keys, before they are imported: each key's name, fingerprint and whether its secret part comes
 * with it. A locked secret key asks for its passphrase here. The field lives only in this dialog's composition (never
 * saved state, #529), and the dialog's window is secure.
 */
@Composable
private fun PgpImportDialog(
    dialog: PgpDialog.Import,
    busy: Boolean,
    onImport: (String) -> Unit,
    onCancel: () -> Unit,
) {
    SecureWindowWhileShown()
    var passphrase by remember(dialog.attempt) { mutableStateOf("") }
    val canImport = !busy && (!dialog.needsPassphrase || passphrase.isNotEmpty())
    AlertDialog(
        onDismissRequest = { if (!busy) onCancel() },
        properties = DialogProperties(securePolicy = SecureFlagPolicy.SecureOn),
        title = { Text(stringResource(R.string.pgp_import_title)) },
        text = {
            Column(
                Modifier.verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                dialog.keys.forEach { key ->
                    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(
                            key.userIds.firstOrNull()?.takeIf { it.isNotBlank() } ?: groupedFingerprint(key.keyId),
                            style = MaterialTheme.typography.titleSmall,
                        )
                        Text(
                            stringResource(
                                when (key.secret) {
                                    PgpSecretKind.NONE -> R.string.pgp_import_public
                                    PgpSecretKind.STUBBED -> R.string.pgp_import_stubbed
                                    PgpSecretKind.UNLOCKED, PgpSecretKind.LOCKED -> R.string.pgp_import_secret
                                },
                            ),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        if (key.revoked) {
                            Text(
                                stringResource(R.string.pgp_key_revoked),
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.error,
                            )
                        }
                        PgpFingerprint(key.fingerprint)
                    }
                }
                if (dialog.needsPassphrase) {
                    Text(stringResource(R.string.pgp_import_passphrase_explain))
                    if (dialog.wrongPassphrase) PgpProblem(stringResource(R.string.pgp_wrong_passphrase))
                    PgpPassphraseField(
                        value = passphrase,
                        onChange = { passphrase = it },
                        label = R.string.pgp_passphrase,
                        enabled = !busy,
                        isError = dialog.wrongPassphrase,
                        tag = PGP_PASSPHRASE_TAG,
                    )
                }
                if (busy) PgpWorking()
            }
        },
        confirmButton = {
            TextButton(
                onClick = { onImport(passphrase) },
                enabled = canImport,
                modifier = Modifier.testTag(PGP_CONFIRM_TAG),
            ) { Text(stringResource(R.string.pgp_import_button)) }
        },
        dismissButton = {
            TextButton(onClick = onCancel, enabled = !busy) { Text(stringResource(R.string.pgp_cancel)) }
        },
    )
}

/**
 * Export a secret key: the warning first, then a new passphrase typed twice. The file is always locked with it; the
 * key is never exported unlocked (#529). The fields live only in this dialog, and its window is secure.
 */
@Composable
private fun PgpExportSecretDialog(
    dialog: PgpDialog.ExportSecret,
    busy: Boolean,
    onExport: (String, String) -> Unit,
    onCancel: () -> Unit,
) {
    SecureWindowWhileShown()
    var passphrase by remember(dialog.attempt) { mutableStateOf("") }
    var repeat by remember(dialog.attempt) { mutableStateOf("") }
    val canExport = !busy && passphrase.isNotEmpty() && repeat.isNotEmpty()
    AlertDialog(
        onDismissRequest = { if (!busy) onCancel() },
        properties = DialogProperties(securePolicy = SecureFlagPolicy.SecureOn),
        title = { Text(stringResource(R.string.pgp_export_secret_title)) },
        text = {
            Column(
                Modifier.verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(stringResource(R.string.pgp_export_secret_warning), color = MaterialTheme.colorScheme.error)
                Text(
                    stringResource(R.string.pgp_passphrase_rule),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                dialog.problem?.let { PgpProblem(stringResource(it)) }
                PgpPassphraseField(
                    value = passphrase,
                    onChange = { passphrase = it },
                    label = R.string.pgp_new_passphrase,
                    enabled = !busy,
                    isError = dialog.problem != null,
                    tag = PGP_PASSPHRASE_TAG,
                )
                PgpPassphraseField(
                    value = repeat,
                    onChange = { repeat = it },
                    label = R.string.pgp_repeat_passphrase,
                    enabled = !busy,
                    isError = dialog.problem != null,
                    tag = PGP_REPEAT_TAG,
                )
                if (busy) PgpWorking()
            }
        },
        confirmButton = {
            TextButton(
                onClick = { onExport(passphrase, repeat) },
                enabled = canExport,
                modifier = Modifier.testTag(PGP_CONFIRM_TAG),
            ) { Text(stringResource(R.string.pgp_export_button)) }
        },
        dismissButton = {
            TextButton(onClick = onCancel, enabled = !busy) { Text(stringResource(R.string.pgp_cancel)) }
        },
    )
}

/**
 * A passphrase field: hidden unless shown, with no suggestions, autocorrect or learning (a password keyboard), and
 * held by its dialog only.
 */
@Composable
private fun PgpPassphraseField(
    value: String,
    onChange: (String) -> Unit,
    label: Int,
    enabled: Boolean,
    isError: Boolean,
    tag: String,
) {
    var shown by remember { mutableStateOf(false) }
    OutlinedTextField(
        value = value,
        onValueChange = onChange,
        label = { Text(stringResource(label)) },
        singleLine = true,
        enabled = enabled,
        isError = isError,
        visualTransformation = if (shown) VisualTransformation.None else PasswordVisualTransformation(),
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, autoCorrectEnabled = false),
        trailingIcon = {
            TextButton(onClick = { shown = !shown }, enabled = enabled) {
                Text(stringResource(if (shown) R.string.pgp_passphrase_hide else R.string.pgp_passphrase_show))
            }
        },
        modifier = Modifier.fillMaxWidth().testTag(tag),
    )
}

/** Why the last try wasn't taken, announced when it appears. */
@Composable
private fun PgpProblem(text: String) {
    Text(
        text,
        color = MaterialTheme.colorScheme.error,
        modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
    )
}

@Composable
private fun PgpWorking() {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier.semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite },
    ) {
        CircularProgressIndicator(Modifier.size(24.dp))
        Text(stringResource(R.string.pgp_working))
    }
}
