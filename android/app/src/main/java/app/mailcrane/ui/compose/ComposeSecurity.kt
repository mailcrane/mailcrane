package app.mailcrane.ui.compose

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.AutocryptRecommendation
import app.mailcrane.ui.text.ltrIsolate

/**
 * Encrypt and Sign (#529, behind the crypto flag), under the recipients: two switches, then what the Autocrypt
 * recommendation says of the recipients, naming those with no key. The scheme is decided underneath (decision 3).
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun ComposeSecurityRow(
    state: ComposeUiState,
    enabled: Boolean,
    onEncrypt: (Boolean) -> Unit,
    onSign: (Boolean) -> Unit,
) {
    Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp)) {
        // A flow row: at large text the second switch goes under the first rather than being cut.
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            FilterChip(
                selected = state.encrypt,
                onClick = { onEncrypt(!state.encrypt) },
                label = { Text(stringResource(R.string.pgp_compose_encrypt)) },
                enabled = enabled,
                leadingIcon = {
                    Icon(
                        painterResource(R.drawable.ic_mc_shield),
                        contentDescription = null,
                        modifier = Modifier.size(FilterChipDefaults.IconSize),
                    )
                },
                modifier = Modifier.testTag("compose-encrypt"),
            )
            FilterChip(
                selected = state.sign,
                onClick = { onSign(!state.sign) },
                label = { Text(stringResource(R.string.pgp_compose_sign)) },
                enabled = enabled,
                modifier = Modifier.testTag("compose-sign"),
            )
        }
        adviceText(state)?.let { advice ->
            Text(
                advice,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier =
                    Modifier
                        .padding(bottom = 4.dp)
                        .testTag("compose-encrypt-advice")
                        .semantics { liveRegion = LiveRegionMode.Polite },
            )
        }
    }
}

/** What the recommendation says (#529), or null with none (no recipients, or none read). */
@Composable
private fun adviceText(state: ComposeUiState): String? {
    val without = state.recipientsWithoutKey
    return when (state.encryptionAdvice) {
        null -> null
        AutocryptRecommendation.ENCRYPT -> stringResource(R.string.pgp_compose_advice_encrypt)
        AutocryptRecommendation.AVAILABLE -> stringResource(R.string.pgp_compose_advice_available)
        AutocryptRecommendation.DISCOURAGE -> stringResource(R.string.pgp_compose_advice_discourage)
        AutocryptRecommendation.DISABLE ->
            if (without.isEmpty()) {
                stringResource(R.string.pgp_compose_advice_disable)
            } else {
                stringResource(R.string.pgp_compose_advice_no_key, without.joinToString(", ") { ltrIsolate(it) })
            }
    }
}

/** Under the subject of an encrypted message (#529): the subject goes in the clear, in the outer header. */
@Composable
internal fun SubjectNotEncryptedNote() {
    Text(
        stringResource(R.string.pgp_compose_subject_not_encrypted),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 16.dp, vertical = 4.dp)
                .testTag("compose-subject-note"),
    )
}

/**
 * A send stopped for recipients with no key (#529): names them, and sends unencrypted only when asked. Cancel is the
 * default (confirm) button; dismissing sends nothing either.
 */
@Composable
internal fun MissingKeysDialog(
    prompt: MissingKeysPrompt,
    onSendUnencrypted: () -> Unit,
    onCancel: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onCancel,
        title = { Text(stringResource(R.string.pgp_compose_missing_keys_title)) },
        text = {
            Text(
                stringResource(
                    R.string.pgp_compose_missing_keys_text,
                    prompt.addresses.joinToString("\n") { ltrIsolate(it) },
                ),
            )
        },
        confirmButton = {
            TextButton(onClick = onCancel) { Text(stringResource(R.string.pgp_compose_missing_keys_cancel)) }
        },
        dismissButton = {
            TextButton(onClick = onSendUnencrypted) {
                Text(stringResource(R.string.pgp_compose_send_unencrypted))
            }
        },
        modifier = Modifier.testTag("compose-missing-keys"),
    )
}

/**
 * Turning encryption off on a reply to (or forward of) encrypted mail (#529, amendment 6): its quote would go
 * unencrypted. Keeping it encrypted is the default button.
 */
@Composable
internal fun PlainReplyDialog(
    onTurnOff: () -> Unit,
    onKeep: () -> Unit,
    originalEncrypted: Boolean = true,
) {
    // A reopened draft only knows it was saved encrypted, not that the original was (#529 review).
    val text = if (originalEncrypted) R.string.pgp_compose_plain_reply_text else R.string.pgp_compose_plain_draft_text
    AlertDialog(
        onDismissRequest = onKeep,
        title = { Text(stringResource(R.string.pgp_compose_plain_reply_title)) },
        text = { Text(stringResource(text)) },
        confirmButton = {
            TextButton(onClick = onKeep) { Text(stringResource(R.string.pgp_compose_plain_reply_keep)) }
        },
        dismissButton = {
            TextButton(onClick = onTurnOff) { Text(stringResource(R.string.pgp_compose_plain_reply_turn_off)) }
        },
    )
}
