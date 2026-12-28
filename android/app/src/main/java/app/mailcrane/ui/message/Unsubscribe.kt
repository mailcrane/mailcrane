package app.mailcrane.ui.message

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.LinkCheck
import app.mailcrane.core.LinkWarning
import app.mailcrane.core.UnsubscribeInfo
import app.mailcrane.core.checkUrl
import app.mailcrane.ui.text.isolate
import app.mailcrane.ui.text.ltrIsolate

/**
 * An unsubscribe email that can be sent straight away from account [from] (#1057): the dialog's Send calls
 * [onSend]; Edit first calls [onEdit] (compose, as before).
 */
data class UnsubscribeEmail(
    val from: String,
    /** The subject and body that will be sent, shown in the dialog (#1089 review): the sender chose them. */
    val subject: String,
    val body: String,
    val onSend: () -> Unit,
    val onEdit: () -> Unit,
)

/**
 * "Unsubscribe" under the message header (M4-10). Tapping asks first, saying which method will be used;
 * nothing happens until the user confirms.
 */
@Composable
internal fun UnsubscribeAction(
    info: UnsubscribeInfo,
    /** How the confirm will unsubscribe: the caller's [unsubscribeMethod], with what the account can do (#3162). */
    method: UnsubscribeMethod?,
    busy: Boolean,
    onConfirm: () -> Unit,
    email: UnsubscribeEmail? = null,
    /** An unsubscribe email for this message is on its way (#1089 review). */
    sending: Boolean = false,
    /** Where the unsubscribe page really goes (#2582); the core's check, faked in tests. */
    linkCheck: (String) -> LinkCheck = ::checkUrl,
) {
    method ?: return
    var asking by rememberSaveable { mutableStateOf(false) }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.padding(horizontal = 8.dp).testTag("unsubscribe"),
    ) {
        TextButton(onClick = { asking = true }, enabled = !busy && !sending) {
            Text(stringResource(R.string.unsubscribe_button))
        }
        if (busy || sending) CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
    }
    if (asking) {
        UnsubscribeDialog(
            info = info,
            method = method,
            onConfirm = {
                asking = false
                onConfirm()
            },
            onDismiss = { asking = false },
            linkCheck = linkCheck,
            email =
                email?.let { e ->
                    e.copy(
                        onSend = {
                            asking = false
                            e.onSend()
                        },
                        onEdit = {
                            asking = false
                            e.onEdit()
                        },
                    )
                },
        )
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun UnsubscribeDialog(
    info: UnsubscribeInfo,
    method: UnsubscribeMethod,
    onConfirm: () -> Unit,
    onDismiss: () -> Unit,
    email: UnsubscribeEmail? = null,
    linkCheck: (String) -> LinkCheck = ::checkUrl,
) {
    val sender = info.sender.ifBlank { stringResource(R.string.message_unknown_sender) }
    val to = info.mailto?.address
    // An email it can send straight away (#1057): Send, or Edit first in compose; it names the account, since
    // the email confirms that address is in use.
    if (method == UnsubscribeMethod.EMAIL && email != null && to != null) {
        AlertDialog(
            onDismissRequest = onDismiss,
            title = { Text(stringResource(R.string.unsubscribe_confirm_title, isolate(sender))) },
            text = {
                // What will be sent, as the sender's header has it: the user sees it before one tap sends it from
                // their account (#1089 review).
                val intro = stringResource(R.string.unsubscribe_send_text, ltrIsolate(to), ltrIsolate(email.from))
                val subject = stringResource(R.string.unsubscribe_send_subject, isolate(email.subject))
                val body = if (email.body.isBlank()) "" else "\n" + email.body
                Text(
                    "$intro\n\n$subject$body",
                    modifier = Modifier.verticalScroll(rememberScrollState()),
                )
            },
            confirmButton = {
                TextButton(onClick = email.onSend, modifier = Modifier.testTag("unsubscribe-send")) {
                    Text(stringResource(R.string.unsubscribe_send))
                }
            },
            dismissButton = {
                // Wraps at large text rather than squeezing the buttons (#1089 review).
                FlowRow(horizontalArrangement = Arrangement.End) {
                    TextButton(onClick = onDismiss) { Text(stringResource(R.string.unsubscribe_cancel)) }
                    TextButton(onClick = email.onEdit, modifier = Modifier.testTag("unsubscribe-edit")) {
                        Text(stringResource(R.string.unsubscribe_edit_first))
                    }
                }
            },
        )
        return
    }
    // The page is named as the link preview names a tapped link's site (#2582): the core's display host, in punycode
    // when its Unicode form could pass for another site, with the same warnings. This dialog is the only check
    // before the browser opens the page or the core posts to it.
    val web = method == UnsubscribeMethod.ONE_CLICK || method == UnsubscribeMethod.WEB
    val check = if (web) remember(info.webUrl, linkCheck) { linkCheck(info.webUrl.orEmpty()) } else null
    // The sender writes the host, so a very long one is cut as the link preview cuts it (#3127).
    val host = shownLink(check?.displayHost.orEmpty())
    // A page the core can't read isn't named at all (#2582 review): only its warning is shown, with nothing to confirm.
    // The core offers no such page (options_from_raw_for keeps only URIs the url crate parses), so this is a guard.
    // A browser page over the cap can't be opened either (#3127): the core posts a one-click itself, so only WEB stops.
    val tooLong = method == UnsubscribeMethod.WEB && tooLongToOpen(info.webUrl.orEmpty())
    val unusable = tooLong || check?.warnings?.contains(LinkWarning.UnsupportedScheme) == true
    val warnings = check?.warnings.orEmpty().filterNot { tooLong && it == LinkWarning.TooLong }
    val explanation =
        when (method) {
            UnsubscribeMethod.ONE_CLICK -> stringResource(R.string.unsubscribe_how_one_click, ltrIsolate(host))
            UnsubscribeMethod.EMAIL ->
                stringResource(R.string.unsubscribe_how_email, ltrIsolate(info.mailto?.address.orEmpty()))
            UnsubscribeMethod.WEB -> stringResource(R.string.unsubscribe_how_web, ltrIsolate(host))
        }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.unsubscribe_confirm_title, isolate(sender))) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState())) {
                if (tooLong) {
                    Text(
                        stringResource(R.string.link_warning_too_long_to_open),
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.error,
                    )
                }
                if (!unusable) Text(explanation)
                for (warning in warnings) {
                    Text(
                        warningText(warning, host),
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.error,
                        modifier = Modifier.padding(top = 12.dp),
                    )
                }
            }
        },
        confirmButton = {
            // Not for a page the core says isn't a web link: the warning says it can't be opened (#2582 self-review).
            if (!unusable) {
                TextButton(onClick = onConfirm) { Text(stringResource(R.string.unsubscribe_button)) }
            }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.unsubscribe_cancel)) } },
    )
}
