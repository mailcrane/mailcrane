package app.mailcrane.settings

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.StringRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.SmimeCertificate
import app.mailcrane.ui.components.MailcraneTopBar
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.util.Locale

internal const val SMIME_SCREEN_TAG = "smime-certificates"

/** The view model store of one opening of the S/MIME screen: a new opening starts from the list again. */
internal const val SMIME_CERTIFICATES_PAGE = "smime-certificates-page"
internal const val SMIME_IMPORT_TAG = "smime-import"
internal const val SMIME_ROW_TAG = "smime-certificate"
internal const val SMIME_REMOVE_TAG = "smime-remove"

/**
 * Settings › Advanced › S/MIME certificates (#669): the account's own certificates and their import, shown only
 * behind the crypto flag. The file comes from the system picker (no storage permission), its password from
 * [SmimePasswordDialog].
 */
@Composable
internal fun SmimeCertificatesScreen(
    accounts: List<AccountSummary>,
    onBack: () -> Unit,
    viewModel: SmimeCertificatesViewModel = hiltViewModel(),
) {
    val ids = remember(accounts) { accounts.map { it.id } }
    LaunchedEffect(viewModel, ids) { viewModel.setAccounts(ids) }
    val state by viewModel.state.collectAsStateWithLifecycle()
    val picker =
        rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
            uri?.let(viewModel::filePicked)
        }
    SmimeCertificatesContent(
        state = state,
        accounts = accounts,
        onBack = onBack,
        actions =
            SmimeActions(
                pick = { picker.launch(SMIME_FILE_TYPES) },
                selectAccount = viewModel::selectAccount,
                retry = viewModel::retry,
                import = viewModel::import,
                cancelImport = viewModel::cancelImport,
                askRemove = viewModel::askRemove,
                confirmRemove = viewModel::confirmRemove,
                cancelRemove = viewModel::cancelRemove,
                errorShown = viewModel::errorShown,
                noticeShown = viewModel::noticeShown,
            ),
    )
}

/** What the screen's controls do: the view model's calls, or a test's. */
internal data class SmimeActions(
    val pick: () -> Unit = {},
    val selectAccount: (Long) -> Unit = {},
    val retry: () -> Unit = {},
    val import: (String) -> Unit = {},
    val cancelImport: () -> Unit = {},
    val askRemove: (SmimeCertificate) -> Unit = {},
    val confirmRemove: () -> Unit = {},
    val cancelRemove: () -> Unit = {},
    val errorShown: () -> Unit = {},
    val noticeShown: (SmimeNotice) -> Unit = {},
)

@Composable
internal fun SmimeCertificatesContent(
    state: SmimeCertificatesState,
    accounts: List<AccountSummary>,
    onBack: () -> Unit,
    actions: SmimeActions,
    nowSeconds: Long = System.currentTimeMillis() / 1000,
) {
    val snackbar = remember { SnackbarHostState() }
    val noticeTexts =
        mapOf(
            SmimeNotice.Kind.Imported to stringResource(R.string.smime_imported),
            SmimeNotice.Kind.Updated to stringResource(R.string.smime_updated),
            SmimeNotice.Kind.Removed to stringResource(R.string.smime_removed),
            SmimeNotice.Kind.RemovedKeyLeft to stringResource(R.string.smime_removed_key_left),
        )
    LaunchedEffect(state.notice) {
        val notice = state.notice ?: return@LaunchedEffect
        snackbar.showSnackbar(noticeTexts.getValue(notice.kind))
        actions.noticeShown(notice)
    }
    Scaffold(
        snackbarHost = { SnackbarHost(snackbar) },
        topBar = {
            MailcraneTopBar(
                title = stringResource(R.string.smime_certificates_title),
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
        SettingsList(padding, rememberScrollState(), Modifier.testTag(SMIME_SCREEN_TAG)) {
            if (accounts.size > 1) {
                ChoiceRow(
                    title = stringResource(R.string.smime_account),
                    valueLabel = accounts.firstOrNull { it.id == state.accountId }?.email,
                    options = accounts.map { ChoiceOption(it.id, it.email) },
                    selected = state.accountId,
                    onSelect = actions.selectAccount,
                    enabled = state.prompt == null,
                )
            }
            val certificates = state.certificates
            when {
                accounts.isEmpty() || state.accountId == null -> SmimeNote(stringResource(R.string.smime_no_account))
                certificates == null && state.loadFailed -> SmimeLoadFailed(actions.retry)
                certificates == null -> SmimeNote(stringResource(R.string.smime_loading))
                else -> {
                    if (state.loadFailed) SmimeLoadFailed(actions.retry)
                    if (certificates.isEmpty()) SmimeNote(stringResource(R.string.smime_empty))
                    certificates.forEach { certificate ->
                        CertificateRow(certificate, nowSeconds, onRemove = { actions.askRemove(certificate) })
                        HorizontalDivider()
                    }
                    Button(
                        onClick = actions.pick,
                        enabled = state.prompt == null,
                        modifier = Modifier.padding(16.dp).testTag(SMIME_IMPORT_TAG),
                    ) { Text(stringResource(R.string.smime_import)) }
                }
            }
        }
    }
    state.prompt?.let { prompt ->
        SmimePasswordDialog(prompt, onImport = actions.import, onCancel = actions.cancelImport)
    }
    state.confirmRemove?.let { certificate ->
        AlertDialog(
            onDismissRequest = actions.cancelRemove,
            title = { Text(stringResource(R.string.smime_remove_title, smimeTitle(certificate))) },
            text = { Text(stringResource(R.string.smime_remove_text)) },
            confirmButton = {
                TextButton(onClick = actions.confirmRemove, enabled = !state.removing) {
                    Text(stringResource(R.string.smime_remove))
                }
            },
            dismissButton = {
                TextButton(onClick = actions.cancelRemove, enabled = !state.removing) {
                    Text(stringResource(R.string.smime_cancel))
                }
            },
        )
    }
    state.error?.let { error ->
        AlertDialog(
            onDismissRequest = actions.errorShown,
            title = { Text(stringResource(error.title)) },
            text = { Text(stringResource(error.text)) },
            confirmButton = { TextButton(onClick = actions.errorShown) { Text(stringResource(R.string.smime_ok)) } },
        )
    }
}

/**
 * One certificate: its address, validity and key state, read by TalkBack as one line ("<address>, valid until
 * <date>, <key state>"). A tap shows the subject, every address and the fingerprint. Expiry is said in words, not
 * by colour alone (P8).
 */
@Composable
private fun CertificateRow(
    certificate: SmimeCertificate,
    nowSeconds: Long,
    onRemove: () -> Unit,
) {
    var expanded by rememberSaveable(certificate.fingerprint) { mutableStateOf(false) }
    val title = smimeTitle(certificate)
    val validity = smimeValidity(certificate, nowSeconds)
    val locale = LocalConfiguration.current.locales[0]
    val validityText = stringResource(validity.text, smimeDate(validity.at, locale = locale))
    val keyText = stringResource(smimeKeyState(certificate))
    val limits =
        buildList {
            if (!certificate.canSign) add(stringResource(R.string.smime_cant_sign))
            if (!certificate.canEncrypt) add(stringResource(R.string.smime_cant_encrypt))
        }
    val spoken = (listOf(title, validityText, keyText) + limits).joinToString(", ")
    val toggleLabel = stringResource(if (expanded) R.string.smime_hide_details else R.string.smime_show_details)
    Column(Modifier.fillMaxWidth().testTag(SMIME_ROW_TAG)) {
        Column(
            Modifier
                .fillMaxWidth()
                .heightIn(min = 48.dp)
                .clickable { expanded = !expanded }
                .clearAndSetSemantics {
                    contentDescription = spoken
                    onClick(label = toggleLabel) {
                        expanded = !expanded
                        true
                    }
                }.padding(horizontal = 16.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Text(title, style = MaterialTheme.typography.titleMedium)
            Text(
                validityText,
                style = MaterialTheme.typography.bodyMedium,
                color =
                    if (validity.text == R.string.smime_valid_until) {
                        MaterialTheme.colorScheme.onSurfaceVariant
                    } else {
                        MaterialTheme.colorScheme.error
                    },
            )
            Text(
                keyText,
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            limits.forEach {
                Text(
                    it,
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
        if (expanded) {
            Column(
                Modifier.fillMaxWidth().padding(horizontal = 16.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                SmimeDetail(stringResource(R.string.smime_subject), certificate.subject)
                SmimeDetail(stringResource(R.string.smime_all_addresses), certificate.addresses.joinToString("\n"))
                SmimeDetail(stringResource(R.string.smime_fingerprint), smimeFingerprint(certificate.fingerprint))
            }
        }
        Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp), horizontalArrangement = Arrangement.End) {
            val removeSpoken = stringResource(R.string.smime_remove_spoken, title)
            TextButton(
                onClick = onRemove,
                modifier = Modifier.testTag(SMIME_REMOVE_TAG).semantics { contentDescription = removeSpoken },
            ) { Text(stringResource(R.string.smime_remove)) }
        }
    }
}

@Composable
private fun SmimeDetail(
    label: String,
    value: String,
) {
    Column(Modifier.fillMaxWidth().semantics(mergeDescendants = true) {}) {
        Text(label, style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Text(value, style = MaterialTheme.typography.bodyMedium)
    }
}

@Composable
private fun SmimeNote(text: String) {
    Text(
        text,
        style = MaterialTheme.typography.bodyMedium,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.fillMaxWidth().padding(16.dp),
    )
}

@Composable
private fun SmimeLoadFailed(retry: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            stringResource(R.string.smime_list_failed),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.error,
            modifier = Modifier.weight(1f),
        )
        TextButton(onClick = retry) { Text(stringResource(R.string.smime_retry)) }
    }
}

/** A certificate's name in the list: its first address, "+n" for the others; its subject with none. */
internal fun smimeTitle(certificate: SmimeCertificate): String {
    val first = certificate.addresses.firstOrNull() ?: return certificate.subject
    val more = certificate.addresses.size - 1
    return if (more > 0) "$first +$more" else first
}

/** Which validity line a certificate shows, and the date (unix seconds) it names. */
internal data class SmimeValidity(
    @param:StringRes val text: Int,
    val at: Long,
)

internal fun smimeValidity(
    certificate: SmimeCertificate,
    nowSeconds: Long,
): SmimeValidity =
    when {
        nowSeconds > certificate.notAfter -> SmimeValidity(R.string.smime_expired_on, certificate.notAfter)
        nowSeconds < certificate.notBefore -> SmimeValidity(R.string.smime_not_valid_until, certificate.notBefore)
        else -> SmimeValidity(R.string.smime_valid_until, certificate.notAfter)
    }

/** Where the private key is, in words. */
@StringRes
internal fun smimeKeyState(certificate: SmimeCertificate): Int =
    when {
        !certificate.hasKey -> R.string.smime_key_missing
        certificate.hardwareBacked -> R.string.smime_key_hardware
        else -> R.string.smime_key_software
    }

/** The SHA-256 fingerprint in groups of four, for reading aloud or comparing by eye. */
internal fun smimeFingerprint(hex: String): String = hex.chunked(4).joinToString(" ")

/** A date in the phone's medium style ("12 Dec 2027" in British English), in its time zone. */
internal fun smimeDate(
    seconds: Long,
    zone: ZoneId = ZoneId.systemDefault(),
    locale: Locale,
): String =
    DateTimeFormatter
        .ofLocalizedDate(FormatStyle.MEDIUM)
        .withLocale(locale)
        .format(Instant.ofEpochSecond(seconds).atZone(zone))
