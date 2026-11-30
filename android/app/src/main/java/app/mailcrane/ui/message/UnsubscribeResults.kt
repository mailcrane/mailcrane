package app.mailcrane.ui.message

import androidx.lifecycle.ViewModel
import app.mailcrane.ui.compose.ComposeResult
import dagger.hilt.android.lifecycle.HiltViewModel
import dagger.hilt.android.scopes.ActivityRetainedScoped
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import javax.inject.Inject

/**
 * The outcome of an unsubscribe email sent from a message's dialog (#1057): [result] is compose's (Undoable, Sent or
 * Queued), or null when nothing was sent. [seq] tells two outcomes apart.
 */
data class UnsubscribeOutcome(
    val messageId: Long,
    val result: ComposeResult?,
    val seq: Long,
)

/**
 * Where unsubscribe sends report, outliving the message screen and a rotation (#1089 review): the screen that
 * started a send may be gone by the time it ends, so MailHome collects [latest] and says what happened, and
 * [sending] and [sent] tell any message screen which of its messages are on their way or done.
 */
@ActivityRetainedScoped
class UnsubscribeResults
    @Inject
    constructor() {
        private val _latest = MutableStateFlow<UnsubscribeOutcome?>(null)

        /** The newest outcome not yet shown. */
        val latest: StateFlow<UnsubscribeOutcome?> = _latest.asStateFlow()

        private val _sending = MutableStateFlow<Set<Long>>(emptySet())

        /** Messages whose unsubscribe email is on its way. */
        val sending: StateFlow<Set<Long>> = _sending.asStateFlow()

        private val _sent = MutableStateFlow<Set<Long>>(emptySet())

        /** Messages whose unsubscribe email went to the outbox or out: their action isn't offered again. */
        val sent: StateFlow<Set<Long>> = _sent.asStateFlow()

        private var seq = 0L

        /** Starts [messageId]'s send; false if one is already on its way for it. */
        fun start(messageId: Long): Boolean {
            var started = false
            _sending.update {
                started = messageId !in it
                it + messageId
            }
            return started
        }

        /** [messageId]'s send ended with [result] (null: nothing sent). */
        fun finish(
            messageId: Long,
            result: ComposeResult?,
        ) {
            _sending.update { it - messageId }
            if (result != null) _sent.update { it + messageId }
            _latest.value = UnsubscribeOutcome(messageId, result, ++seq)
        }

        /** MailHome showed [outcome]; a newer one posted meanwhile stays. */
        fun shown(outcome: UnsubscribeOutcome) {
            _latest.compareAndSet(outcome, null)
        }
    }

/** MailHome's handle on [UnsubscribeResults]. */
@HiltViewModel
class UnsubscribeResultsViewModel
    @Inject
    constructor(
        val results: UnsubscribeResults,
    ) : ViewModel()
