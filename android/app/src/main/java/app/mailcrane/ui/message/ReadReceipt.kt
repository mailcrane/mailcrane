package app.mailcrane.ui.message

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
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
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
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

/** A read receipt request answered here (#2572): [sent] for Send receipt, false for Don't send. */
data class ReceiptAnswered(
    val sent: Boolean,
)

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

        private val _answers =
            MutableSharedFlow<ReceiptAnswered>(extraBufferCapacity = 1, onBufferOverflow = BufferOverflow.DROP_OLDEST)

        /**
         * An answer the core took (#2572): the screen confirms it, as the card goes. Not for a request that was no
         * longer asked or a message that's gone, where nothing was done, nor for a failure, which [failures] reports.
         */
        val answers: SharedFlow<ReceiptAnswered> = _answers.asSharedFlow()

        /** Send: queues message [messageId]'s receipt from account [accountId]. */
        fun send(
            messageId: Long,
            accountId: Long,
        ) = answer(messageId, sent = true) { core.send(accountId, messageId) }

        /** Don't send: sends nothing, and the message isn't asked again. */
        fun decline(
            messageId: Long,
            accountId: Long,
        ) = answer(messageId, sent = false) { core.decline(accountId, messageId) }

        private fun answer(
            messageId: Long,
            sent: Boolean,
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
                    _answers.tryEmit(ReceiptAnswered(sent))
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
 * [address] with the middle of its local part cut to "…", as little as [fits] allows, and its domain always whole
 * (#2572 review): the sender picks every character, so the host a receipt goes to is never the part that's cut.
 * [address] itself when it fits; null when not even "…@domain" does, and the caller lets the line wrap. Cut on code
 * points, so a surrogate pair is never split.
 */
internal fun cutLocalPart(
    address: String,
    fits: (String) -> Boolean,
): String? {
    if (fits(address)) return address
    val at = address.lastIndexOf('@')
    if (at <= 0) return null
    val local = address.substring(0, at).codePoints().toArray()
    val domain = address.substring(at)

    fun kept(n: Int): String {
        val front = (n + 1) / 2
        val sb = StringBuilder()
        for (i in 0 until front) sb.appendCodePoint(local[i])
        sb.append('…')
        for (i in local.size - (n - front) until local.size) sb.appendCodePoint(local[i])
        return sb.append(domain).toString()
    }
    // The most of the local part that fits: fewer characters kept never make the line longer.
    var lo = 0
    var hi = local.size - 1
    var best: String? = null
    while (lo <= hi) {
        val n = (lo + hi) / 2
        val line = kept(n)
        if (fits(line)) {
            best = line
            lo = n + 1
        } else {
            hi = n - 1
        }
    }
    return best
}

/**
 * The read receipt card (#264, #2572): an icon and a title, what the sender asks, the address the receipt would go to
 * on one line, and Don't send and Send receipt. A long address has the middle of its local part cut ([cutLocalPart]),
 * so its start and its whole domain stay in view, and wraps if even that doesn't fit; a tap shows all of it, as
 * TalkBack always reads it, so a sender can't hide where a receipt goes in the part that's cut (#2572 self-review).
 * Drawn in native UI outside the content, so a message can't imitate it; on the invitation card's background, which
 * the outlined button's border meets 3:1 on (#2043).
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun ReadReceiptBanner(
    request: ReceiptRequest,
    answering: ReceiptAnswering,
) {
    val resources = LocalResources.current
    val to = stringResource(R.string.receipt_to, ltrIsolate(request.sendTo))
    var whole by rememberSaveable(request.sendTo) { mutableStateOf(false) }
    val measurer = rememberTextMeasurer()
    val toStyle = MaterialTheme.typography.bodyMedium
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
            BoxWithConstraints(Modifier.fillMaxWidth()) {
                val width = constraints.maxWidth
                // The line as laid out: the whole address once tapped, else as much as fits on one line.
                val cut =
                    remember(to, width, toStyle, whole) {
                        if (whole) {
                            request.sendTo
                        } else {
                            cutLocalPart(request.sendTo) { address ->
                                !measurer
                                    .measure(
                                        resources.getString(R.string.receipt_to, ltrIsolate(address)),
                                        toStyle,
                                        softWrap = false,
                                        maxLines = 1,
                                        constraints = Constraints(maxWidth = width),
                                    ).didOverflowWidth
                            }
                        }
                    }
                // Not even "…@domain" fits (very large text): the whole address, wrapped.
                val shown = cut ?: request.sendTo
                Text(
                    stringResource(R.string.receipt_to, ltrIsolate(shown)),
                    style = toStyle,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    // Never limited to one line: if the layout came out a hair wider than the measure, the line
                    // wraps rather than clip the end of the domain.
                    overflow = TextOverflow.Clip,
                    modifier =
                        Modifier
                            .testTag(RECEIPT_TO)
                            .then(
                                // Tappable while cut; at least 48 dp tall to tap, though the text is one line.
                                if (shown != request.sendTo) {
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
            }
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
