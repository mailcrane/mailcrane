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
 * Queued), or null when nothing was sent. [seq] tells two outcomes apart. [webPage]: the message also offers a web
 * page, which its next Unsubscribe uses when the email wasn't sent (#3162).
 */
data class UnsubscribeOutcome(
    val messageId: Long,
    val result: ComposeResult?,
    val seq: Long,
    val webPage: Boolean = false,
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

        private val _failed = MutableStateFlow<Set<Long>>(emptySet())

        /**
         * Messages whose unsubscribe email wasn't sent (#3162): their web page is offered instead, if they have one.
         * A later send that goes through takes a message off.
         */
        val failed: StateFlow<Set<Long>> = _failed.asStateFlow()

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

        /**
         * [messageId]'s send ended with [result] (null: nothing sent); [webPage]: it offers a web page too; [failed]
         * false: cut off with the screen, so not kept as a failed send.
         */
        fun finish(
            messageId: Long,
            result: ComposeResult?,
            webPage: Boolean = false,
            failed: Boolean = true,
        ) {
            _sending.update { it - messageId }
            if (result != null) {
                _failed.update { it - messageId }
                _sent.update { it + messageId }
            } else if (failed) {
                _failed.update { it + messageId }
            }
            _latest.value = UnsubscribeOutcome(messageId, result, ++seq, webPage)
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
