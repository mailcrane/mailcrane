package app.mailcrane.ui.compose

import androidx.lifecycle.ViewModel
import app.mailcrane.ui.components.undoTimeLeft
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

/** A left outcome MailHome says now, with [result] as it is said: see [nextLeftOutcome]. */
data class LeftSaying(
    val outcome: LeftOutcome,
    val result: ComposeResult,
)

/**
 * The outcome MailHome may say now: the oldest of [pending], once what it would replace on screen is gone, so a
 * second left message's notice or Undo never wipes the first's before it was seen (#1997). An Undo whose window had
 * closed by [now] is said only as sent, and is a notice like any other (#2853 review): it is turned into one before
 * the wait is chosen. An Undo is held back while another Undo is offered; a notice while one is up, and while
 * Compose is open ([composing]), as the mailbox, its only reader, is hidden and that Compose's own result would
 * replace it unseen (#2853 review). Undo's snackbar shows over Compose, so an Undo is not held for it: while
 * Compose is open, the first Undo still in its window goes ahead of the notices held, rather than running out
 * behind them (#2853 self-review).
 */
fun nextLeftOutcome(
    pending: List<LeftOutcome>,
    noticeShowing: Boolean,
    undoOffered: Boolean,
    composing: Boolean,
    now: Long,
): LeftSaying? {
    if (composing) {
        if (undoOffered) return null
        return pending.firstNotNullOfOrNull { outcome ->
            outcome.result
                .saidAt(now)
                .takeIf { it is ComposeResult.Undoable }
                ?.let { LeftSaying(outcome, it) }
        }
    }
    val next = pending.firstOrNull() ?: return null
    val said = next.result.saidAt(now)
    val busy = if (said is ComposeResult.Undoable) undoOffered else noticeShowing
    return LeftSaying(next, said).takeUnless { busy }
}

/** This result as said at [now]: an Undo whose window has closed is only a plain Sent (#1997). */
private fun ComposeResult.saidAt(now: Long): ComposeResult =
    if (this is ComposeResult.Undoable && undoTimeLeft(sentAt, now, seconds * 1_000L) <= 0) {
        ComposeResult.Sent(emptyList())
    } else {
        this
    }

/**
 * Whether a left message's result is worth saying: what a close or a saved draft gives is nothing new. Every
 * result is named (#2853 review), so a new one can't be left out unseen as QueuedLocked was.
 */
fun ComposeResult.isSendOutcome(): Boolean =
    when (this) {
        is ComposeResult.Sent,
        ComposeResult.Queued,
        ComposeResult.QueuedLocked,
        is ComposeResult.Undoable,
        is ComposeResult.Scheduled,
        -> true
        ComposeResult.Closed,
        ComposeResult.SavedDraft,
        is ComposeResult.LeftWithoutFiles,
        -> false
    }

/** MailHome's handle on [ComposeLeftResults]. */
@HiltViewModel
class LeftSendsViewModel
    @Inject
    constructor(
        val results: ComposeLeftResults,
    ) : ViewModel()
