package app.mailcrane.ui.message

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.core.InviteAnswer
import app.mailcrane.core.InviteCore
import app.mailcrane.core.InviteFailure
import app.mailcrane.settings.AppSettings
import app.mailcrane.ui.components.UndoClock
import dagger.hilt.android.lifecycle.HiltViewModel
import dagger.hilt.android.scopes.ActivityRetainedScoped
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import javax.inject.Inject

/** Why an invite's answer wasn't sent (#263): each has its own words. */
enum class InviteRefusal { NOT_ATTENDEE, NO_ORGANIZER, ALREADY_ANSWERED, EARLIER_SENDING, OTHER }

/** What became of an answer, said by MailHome, which outlives the message screen (#263). [seq] tells two apart. */
sealed interface InviteOutcome {
    val seq: Long

    /**
     * The answer waits in the outbox as [outboxId] for Undo send's [seconds], from [sentAt] on the [UndoClock];
     * [text] ("Accepted: Team sync") names it on the Undo snackbar.
     */
    data class Undoable(
        val messageId: Long,
        val outboxId: Long,
        val text: String,
        val seconds: Int,
        val sentAt: Long,
        override val seq: Long,
    ) : InviteOutcome

    /** Nothing was sent. */
    data class Refused(
        val reason: InviteRefusal,
        override val seq: Long,
    ) : InviteOutcome
}

/** The [InviteRefusal] for [e]. */
fun inviteRefusalOf(e: InviteFailure): InviteRefusal =
    when (e) {
        is InviteFailure.NotAnAttendee -> InviteRefusal.NOT_ATTENDEE
        is InviteFailure.NoOrganizer -> InviteRefusal.NO_ORGANIZER
        is InviteFailure.AlreadyAnswered -> InviteRefusal.ALREADY_ANSWERED
        is InviteFailure.EarlierReplySending -> InviteRefusal.EARLIER_SENDING
        else -> InviteRefusal.OTHER
    }

/**
 * Where invite answers report (#263), outliving the message screen and a rotation, as [UnsubscribeResults] does:
 * MailHome collects [latest] and offers Undo with compose's own Undo send snackbar, which stays while the user moves
 * on; a message screen reads [waiting] and [changes]. The card's answer itself is always the core's, read again
 * after each change, never one held here (#2039 self-review).
 */
@ActivityRetainedScoped
class InviteReplies
    @Inject
    constructor() {
        private val _latest = MutableStateFlow<InviteOutcome?>(null)

        /** The newest outcome not yet shown. */
        val latest: StateFlow<InviteOutcome?> = _latest.asStateFlow()

        // Message id to whether its reply is queued (true) or still being built (false).
        private val _waiting = MutableStateFlow<Map<Long, Boolean>>(emptyMap())

        /**
         * Messages whose answer is being queued, or was queued and its card not yet read again: their buttons wait,
         * so a second tap sends nothing.
         */
        val waiting: StateFlow<Map<Long, Boolean>> = _waiting.asStateFlow()

        private val _changes =
            MutableSharedFlow<Long>(extraBufferCapacity = 16, onBufferOverflow = BufferOverflow.DROP_OLDEST)

        /** Messages whose invite answer changed (queued or undone): a screen showing one reads it again. */
        val changes: SharedFlow<Long> = _changes.asSharedFlow()

        private var seq = 0L

        /** Starts [messageId]'s answer; false if one is already waiting. */
        fun start(messageId: Long): Boolean {
            var started = false
            _waiting.update {
                started = messageId !in it
                if (started) it + (messageId to false) else it
            }
            return started
        }

        /** [messageId]'s answer is in the outbox: its card is read again, and the buttons wait until it is. */
        fun queued(messageId: Long) {
            _waiting.update { if (messageId in it) it + (messageId to true) else it }
            _changes.tryEmit(messageId)
        }

        /** [messageId]'s answer was refused for [reason]: nothing was sent, and the buttons are back. */
        fun refused(
            messageId: Long,
            reason: InviteRefusal,
        ) {
            _waiting.update { it - messageId }
            _latest.value = InviteOutcome.Refused(reason, ++seq)
        }

        /** Offers Undo for an answer queued with a delay. */
        fun offer(
            messageId: Long,
            outboxId: Long,
            text: String,
            seconds: Int,
            sentAt: Long,
        ) {
            _latest.value = InviteOutcome.Undoable(messageId, outboxId, text, seconds, sentAt, ++seq)
        }

        /**
         * [messageId]'s card was read: a queued answer's wait is over, since the card now has it from the core. One
         * still being built keeps waiting.
         */
        fun cardRead(messageId: Long) {
            _waiting.update { if (it[messageId] == true) it - messageId else it }
        }

        /** [messageId]'s answer was taken back: its card is read again and offers the buttons. */
        fun undone(messageId: Long) {
            _waiting.update { it - messageId }
            _changes.tryEmit(messageId)
        }

        /** MailHome showed [outcome]; a newer one posted meanwhile stays. */
        fun shown(outcome: InviteOutcome) {
            _latest.compareAndSet(outcome, null)
        }
    }

/** MailHome's handle on [InviteReplies]. */
@HiltViewModel
class InviteRepliesViewModel
    @Inject
    constructor(
        val replies: InviteReplies,
    ) : ViewModel()

/**
 * Answers the calendar invites the message screen shows (#263): Accept, Maybe or Decline goes to the organiser
 * through the outbox, held for Undo send when it's on. What became of it goes to [replies].
 */
@HiltViewModel
class InviteViewModel
    @Inject
    constructor(
        private val core: InviteCore,
        private val settings: AppSettings,
        private val clock: UndoClock,
        val replies: InviteReplies,
    ) : ViewModel() {
        /**
         * Sends [answer] to the invite in message [messageId] of account [accountId], with [text] as the reply's
         * subject and text part. One answer per message: a second tap while one is waiting does nothing.
         */
        fun answer(
            messageId: Long,
            accountId: Long,
            answer: InviteAnswer,
            text: String,
        ) {
            if (!replies.start(messageId)) return
            viewModelScope.launch {
                var queued = false
                try {
                    val delay = settings.undoSendSeconds.first()
                    // Before the call: the outbox's wait starts inside it, as for compose's send (#679 review).
                    val sentAt = clock.now()
                    // Once asked, finished even if the screen goes: a reply the core queued still gets its Undo
                    // (InviteReplies outlives this view model) and the card is read again (#2039 review).
                    withContext(NonCancellable) {
                        val outboxId = core.reply(accountId, messageId, answer, text, delay)
                        replies.queued(messageId)
                        queued = true
                        if (delay > 0) replies.offer(messageId, outboxId, text, delay, sentAt)
                    }
                } catch (e: InviteFailure) {
                    replies.refused(messageId, inviteRefusalOf(e))
                } catch (e: CancellationException) {
                    // Not queued here: the buttons are free again, and the card is read again in case the core did queue it.
                    if (!queued) replies.undone(messageId)
                    throw e
                } catch (_: Exception) {
                    // Never crash (AGENTS.md §3): anything else, such as a UniFFI internal error, is a refusal.
                    replies.refused(messageId, InviteRefusal.OTHER)
                }
            }
        }
    }

/**
 * Reads the shown message again when [replies] says its invite's answer changed (#263): queued or undone. [shownId]
 * and [reread] are always the current ones, so after J/K moves to another message (a new view model in the same
 * slot) its card is the one read again (#2039 review).
 */
@Composable
internal fun RereadOnInviteChange(
    replies: InviteReplies,
    shownId: Long?,
    reread: () -> Unit,
) {
    val id by rememberUpdatedState(shownId)
    val onChange by rememberUpdatedState(reread)
    LaunchedEffect(replies) {
        // A change while no screen collected (a rotation mid-answer) isn't replayed: an answer still waiting for its
        // card's read is read now, before the card's read frees its buttons (#2039 self-review).
        if (replies.waiting.value[id] == true) onChange()
        replies.changes.collect { if (it == id) onChange() }
    }
}
