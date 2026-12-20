package app.mailcrane.ui.message

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.ReceiptCore
import app.mailcrane.core.ReceiptFailure
import app.mailcrane.core.ReceiptRequest
import app.mailcrane.ui.text.ltrIsolate
import app.mailcrane.ui.theme.outlinedButtonBorder
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import javax.inject.Inject

/** The read receipt banner's test tag (#264). */
internal const val RECEIPT_BANNER = "receipt-banner"

/** The read receipt card's address line (#2572). */
internal const val RECEIPT_TO = "receipt-to"

/**
 * The read receipt [message] asks for, to offer (#264): null when it asks none (the core leaves it out once
 * answered, for a Never account, and when the request can't be trusted), or once answered here ([answered]), before
 * the message is read again.
 */
fun receiptOffer(
    message: MessageDetail?,
    answered: Set<Long>,
): ReceiptRequest? = message?.takeIf { it.id !in answered }?.receiptRequest

/** Send and Don't send on the reader's read receipt banner (#264); [waiting] while one is being queued. */
data class ReceiptAnswering(
    val waiting: Boolean,
    val onSend: () -> Unit,
    val onDecline: () -> Unit,
)

/**
 * Answers the read receipt requests the message screen shows (#264): Send queues the receipt through the outbox,
 * Don't send sends nothing. Only these taps send one: never opening the message, and never a background path.
 * One answer per message: a second tap while one is under way, or after it, does nothing.
 */
@HiltViewModel
class ReadReceiptViewModel
    @Inject
    constructor(
        private val core: ReceiptCore,
    ) : ViewModel() {
        private val _answered = MutableStateFlow<Set<Long>>(emptySet())

        /** Messages answered here: their banner is gone, even before they are read again. */
        val answered: StateFlow<Set<Long>> = _answered.asStateFlow()

        private val _waiting = MutableStateFlow<Set<Long>>(emptySet())

        /** Messages whose answer is being queued: their buttons wait. */
        val waiting: StateFlow<Set<Long>> = _waiting.asStateFlow()

        private val _failures =
            MutableSharedFlow<Unit>(extraBufferCapacity = 1, onBufferOverflow = BufferOverflow.DROP_OLDEST)

        /** An answer couldn't be saved: the banner stays, and the screen says so. */
        val failures: SharedFlow<Unit> = _failures.asSharedFlow()

        /** Send: queues message [messageId]'s receipt from account [accountId]. */
        fun send(
            messageId: Long,
            accountId: Long,
        ) = answer(messageId) { core.send(accountId, messageId) }

        /** Don't send: sends nothing, and the message isn't asked again. */
        fun decline(
            messageId: Long,
            accountId: Long,
        ) = answer(messageId) { core.decline(accountId, messageId) }

        private fun answer(
            messageId: Long,
            call: suspend () -> Unit,
        ) {
            if (messageId in _answered.value) return
            var started = false
            _waiting.update {
                started = messageId !in it
                if (started) it + messageId else it
            }
            if (!started) return
            viewModelScope.launch {
                try {
                    // Once asked, finished even if the screen goes: a receipt the core queued is answered.
                    withContext(NonCancellable) { call() }
                    _answered.update { it + messageId }
                } catch (_: ReceiptFailure.NotAsked) {
                    // Answered already (a second tap, another device) or the setting changed: nothing was sent.
                    _answered.update { it + messageId }
                } catch (_: ReceiptFailure.NotFound) {
                    // The message is gone: nothing to answer.
                    _answered.update { it + messageId }
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    // Storage, or a UniFFI internal error: never a crash (AGENTS.md §3); the banner stays to try again.
                    _failures.tryEmit(Unit)
                } finally {
                    _waiting.update { it - messageId }
                }
            }
        }
    }

/**
 * The read receipt card (#264, #2572): an icon and a title, what the sender asks, the address the receipt would go to
 * on one line, and Don't send and Send receipt. A long address is cut in the middle, so its start and its domain stay
 * in view; a tap shows all of it, as TalkBack always reads it, so a sender can't hide where a receipt goes in the
 * part that's cut (#2572 self-review). Drawn in native UI outside the content, so a message can't imitate it; on the
 * invitation card's background, which the outlined button's border meets 3:1 on (#2043).
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun ReadReceiptBanner(
    request: ReceiptRequest,
    answering: ReceiptAnswering,
) {
    val to = stringResource(R.string.receipt_to, ltrIsolate(request.sendTo))
    var whole by rememberSaveable(request.sendTo) { mutableStateOf(false) }
    Surface(
        color = inviteCardColor(MaterialTheme.colorScheme),
        contentColor = MaterialTheme.colorScheme.onSurface,
        shape = MaterialTheme.shapes.medium,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp).testTag(RECEIPT_BANNER),
    ) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Icon(
                    painterResource(R.drawable.ic_mc_mail_open),
                    contentDescription = null,
                    tint = MaterialTheme.colorScheme.primary,
                )
                Text(
                    stringResource(R.string.receipt_title),
                    style = MaterialTheme.typography.titleMedium,
                    modifier = Modifier.semantics { heading() },
                )
            }
            Text(stringResource(R.string.receipt_explain), style = MaterialTheme.typography.bodyMedium)
            Text(
                to,
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = if (whole) Int.MAX_VALUE else 1,
                // A middle ellipsis keeps the text on one line, so the whole address is laid out without one.
                overflow = if (whole) TextOverflow.Clip else TextOverflow.MiddleEllipsis,
                modifier =
                    Modifier
                        .testTag(RECEIPT_TO)
                        .then(
                            // Always tappable until shown whole: a middle ellipsis lays the cut text out as one line
                            // that fits, so the layout doesn't say whether it was cut.
                            // At least 48 dp tall to tap, though the text is one line.
                            if (!whole) {
                                Modifier
                                    .minimumInteractiveComponentSize()
                                    .clickable(onClickLabel = stringResource(R.string.receipt_show_address)) {
                                        whole = true
                                    }
                            } else {
                                Modifier
                            },
                        ).semantics { contentDescription = to },
            )
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                modifier = Modifier.fillMaxWidth().padding(top = 8.dp),
            ) {
                OutlinedButton(
                    onClick = answering.onDecline,
                    enabled = !answering.waiting,
                    border = outlinedButtonBorder(enabled = !answering.waiting),
                ) { Text(stringResource(R.string.receipt_decline)) }
                Button(onClick = answering.onSend, enabled = !answering.waiting) {
                    Text(stringResource(R.string.receipt_send))
                }
            }
        }
    }
}
