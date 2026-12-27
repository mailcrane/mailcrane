package app.mailcrane.ui.compose

import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.ComposeCore
import app.mailcrane.core.ReplyKind
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import javax.inject.Inject

/** A Reply all that reaches [count] people, waiting for the user to say how to reply (#3020). */
data class ReplyAllAsk(
    val request: ReplyRequest,
    val count: Int,
)

/**
 * Asks before a Reply all to many people opens Compose (#3020): at or above the account's threshold (10 unless the
 * user changed it, never at 0), counted as the reply's To and Cc would be, without the user's own addresses. Any other
 * reply, or one whose count can't be read, opens at once: the question is a reminder, never a reason not to reply.
 * Held here, not in the screen, so the question survives a rotation.
 */
@HiltViewModel
class ReplyAllConfirmViewModel
    @Inject
    constructor(
        private val core: ComposeCore,
    ) : ViewModel() {
        private val _asking = MutableStateFlow<ReplyAllAsk?>(null)

        /** The Reply all being asked about; null when none. */
        val asking: StateFlow<ReplyAllAsk?> = _asking.asStateFlow()

        private val _open = MutableStateFlow<ReplyRequest?>(null)

        /** The reply to open Compose with now; the screen calls [opened] once it has. */
        val open: StateFlow<ReplyRequest?> = _open.asStateFlow()

        /** The Reply all being counted: a newer tap cancels it, so a late count never asks over another reply. */
        private var counting: Job? = null

        /** The user chose [request]: a Reply all is counted first, anything else opens at once. */
        fun request(request: ReplyRequest) {
            counting?.cancel()
            counting = null
            if (request.kind != ReplyKind.REPLY_ALL) {
                _open.value = request
                return
            }
            counting =
                viewModelScope.launch {
                    val count =
                        try {
                            core.replyAllToConfirm(request.messageId)
                        } catch (e: CancellationException) {
                            throw e
                        } catch (_: Exception) {
                            null
                        }
                    if (count == null) _open.value = request else _asking.value = ReplyAllAsk(request, count)
                    counting = null
                }
        }

        /** "Reply all": the reply as asked. */
        fun replyAll() {
            val ask = _asking.value ?: return
            _asking.value = null
            _open.value = ask.request
        }

        /** "Reply to sender only": a plain reply to the same message. */
        fun senderOnly() {
            val ask = _asking.value ?: return
            _asking.value = null
            _open.value = ask.request.copy(kind = ReplyKind.REPLY)
        }

        /** Dismissed: nothing opens. */
        fun cancel() {
            _asking.value = null
        }

        /** Compose opened with [open]. */
        fun opened() {
            _open.value = null
        }
    }

/** "Reply to 14 people?" (#3020): Reply all, or the safe choice one tap away, a reply to the sender only. */
@Composable
internal fun ReplyAllDialog(
    count: Int,
    onReplyAll: () -> Unit,
    onSenderOnly: () -> Unit,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(pluralStringResource(R.plurals.reply_all_confirm_title, count, count)) },
        confirmButton = {
            TextButton(onClick = onReplyAll, modifier = Modifier.testTag("reply-all-confirm")) {
                Text(stringResource(R.string.reply_all_confirm_all))
            }
        },
        dismissButton = {
            TextButton(onClick = onSenderOnly, modifier = Modifier.testTag("reply-all-sender-only")) {
                Text(stringResource(R.string.reply_all_confirm_sender))
            }
        },
        modifier = Modifier.testTag("reply-all-dialog"),
    )
}
