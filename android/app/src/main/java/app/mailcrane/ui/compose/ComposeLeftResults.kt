package app.mailcrane.ui.compose

import androidx.lifecycle.ViewModel
import dagger.hilt.android.lifecycle.HiltViewModel
import dagger.hilt.android.scopes.ActivityRetainedScoped
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import java.util.concurrent.atomic.AtomicLong
import javax.inject.Inject

/** A send outcome of a message whose Compose screen had left, waiting to be said. [seq] tells two apart (#1997). */
data class LeftOutcome(
    val result: ComposeResult,
    val seq: Long,
)

/**
 * Where the outcome of a message whose screen left without closing it (an account switch, the app lock, a store
 * re-open) is handed (#1997): the next Compose ended that message (#1989), and its result would otherwise be dropped,
 * so no Undo was offered and no rejected recipient was named. Like [app.mailcrane.ui.message.UnsubscribeResults] it
 * outlives the Compose view model and a rotation: MailHome collects [pending] and says each outcome once, in order.
 * It is a queue, not one value, so two messages left in a row don't replace each other.
 */
@ActivityRetainedScoped
class ComposeLeftResults
    @Inject
    constructor() {
        private val _pending = MutableStateFlow<List<LeftOutcome>>(emptyList())

        /** The outcomes not yet shown, oldest first. */
        val pending: StateFlow<List<LeftOutcome>> = _pending.asStateFlow()

        private val seq = AtomicLong()

        /** Queues [result] of a left message. */
        fun post(result: ComposeResult) {
            val outcome = LeftOutcome(result, seq.incrementAndGet())
            _pending.update { it + outcome }
        }

        /** MailHome showed [outcome]. */
        fun shown(outcome: LeftOutcome) {
            _pending.update { it - outcome }
        }
    }

/**
 * The outcome MailHome may say now: the oldest of [pending], once what it would replace on screen is gone, so a
 * second left message's notice or Undo never wipes the first's before it was seen (#1997). An Undo is held back
 * while another Undo is offered, any other result while a notice is up.
 */
fun nextLeftOutcome(
    pending: List<LeftOutcome>,
    noticeShowing: Boolean,
    undoOffered: Boolean,
): LeftOutcome? {
    val next = pending.firstOrNull() ?: return null
    val busy = if (next.result is ComposeResult.Undoable) undoOffered else noticeShowing
    return next.takeUnless { busy }
}

/** Whether a left message's [result] is worth saying: what a close or a saved draft gives is nothing new. */
fun ComposeResult.isSendOutcome(): Boolean =
    this is ComposeResult.Sent ||
        this is ComposeResult.Queued ||
        this is ComposeResult.Undoable ||
        this is ComposeResult.Scheduled

/** MailHome's handle on [ComposeLeftResults]. */
@HiltViewModel
class LeftSendsViewModel
    @Inject
    constructor(
        val results: ComposeLeftResults,
    ) : ViewModel()
