package app.mailcrane.ui.message

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.core.InviteAnswer
import app.mailcrane.core.InviteCore
import app.mailcrane.core.InviteFailure
import app.mailcrane.settings.AppSettings
import app.mailcrane.ui.components.PendingEvents
import app.mailcrane.ui.components.UndoClock
import app.mailcrane.ui.components.undoTimeLeft
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import javax.inject.Inject

/** Why an invite's answer wasn't sent (#263): each has its own words. */
enum class InviteRefusal { NOT_ATTENDEE, NO_ORGANIZER, ALREADY_ANSWERED, EARLIER_SENDING, OTHER }

/** What the invite card tells the screen once (#263). */
sealed interface InviteEffect {
    /** The answer waits in the outbox for Undo send's [seconds], from [sentAt] on the [UndoClock]. */
    data class Undoable(
        val messageId: Long,
        val outboxId: Long,
        val answer: InviteAnswer,
        val seconds: Int,
        val sentAt: Long,
    ) : InviteEffect

    /** Nothing was sent. */
    data class Refused(
        val reason: InviteRefusal,
    ) : InviteEffect

    /** Undo came after the answer started sending. */
    data object TooLateToUndo : InviteEffect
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
 * Answers the calendar invites the message screen shows (#263): Accept, Maybe or Decline goes to the organiser
 * through the outbox, held for Undo send when it's on. The answer shows on the card at once, before the message is
 * read again; a refused one leaves the card as it was.
 */
@HiltViewModel
class InviteViewModel
    @Inject
    constructor(
        private val core: InviteCore,
        private val settings: AppSettings,
        private val clock: UndoClock,
    ) : ViewModel() {
        private val _answers = MutableStateFlow<Map<Long, InviteAnswer>>(emptyMap())

        /** The answers given here, by message: the card shows them until it's read again with its own. */
        val answers: StateFlow<Map<Long, InviteAnswer>> = _answers.asStateFlow()

        private val _sending = MutableStateFlow<Set<Long>>(emptySet())

        /** The messages whose answer is being queued: their buttons wait. */
        val sending: StateFlow<Set<Long>> = _sending.asStateFlow()

        val effects = PendingEvents<InviteEffect>()

        /**
         * Sends [answer] to the invite in message [messageId] of account [accountId], with [text] as the reply's
         * subject and text part. One answer per message: a second tap while one is queued or given does nothing.
         */
        fun answer(
            messageId: Long,
            accountId: Long,
            answer: InviteAnswer,
            text: String,
        ) {
            if (messageId in _answers.value) return
            var started = false
            _sending.update {
                started = messageId !in it
                it + messageId
            }
            if (!started) return
            viewModelScope.launch {
                try {
                    val delay = settings.undoSendSeconds.first()
                    // Before the call: the outbox's wait starts inside it, as for compose's send (#679 review).
                    val sentAt = clock.now()
                    val outboxId = core.reply(accountId, messageId, answer, text, delay)
                    _answers.update { it + (messageId to answer) }
                    if (delay > 0) effects.post(InviteEffect.Undoable(messageId, outboxId, answer, delay, sentAt))
                } catch (e: InviteFailure) {
                    effects.post(InviteEffect.Refused(inviteRefusalOf(e)))
                } finally {
                    _sending.update { it - messageId }
                }
            }
        }

        /** What is left of [offer]'s Undo window, in milliseconds. */
        fun undoTimeLeft(offer: InviteEffect.Undoable): Long =
            undoTimeLeft(offer.sentAt, clock.now(), offer.seconds * 1_000L)

        /** Takes [offer]'s answer back: the card offers its buttons again, or says it was too late. */
        fun undo(offer: InviteEffect.Undoable) {
            viewModelScope.launch {
                if (core.undo(offer.outboxId)) {
                    _answers.update { it - offer.messageId }
                } else {
                    effects.post(InviteEffect.TooLateToUndo)
                }
            }
        }
    }
