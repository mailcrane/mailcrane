package app.mailcrane.ui.conversation

import app.mailcrane.core.AttachmentInfo
import app.mailcrane.ui.message.SaveTarget
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.mapNotNull
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.withTimeoutOrNull

/** How long a save-as result waits for its card to be composed again after a restore (#1871). */
internal const val CARD_RETURN_WAIT_MS = 10_000L

/**
 * A card's Save as: its message's view model writes [attachment] and copies it into [target] (#2764). The job ends when
 * it has, or when it asks for the screen lock.
 */
internal typealias CardSave = (attachment: AttachmentInfo, target: SaveTarget) -> Job

/**
 * The composed cards' Save as, by message (#1871 review). A conversation has one save-as picker at its own level,
 * always composed, rather than one per card: after a process death only the newest and unread messages come back
 * expanded, and a card off screen isn't composed, so a card's own picker could miss its result and the save would
 * end in silence. The result goes to its card's view model when the card is composed, so the screen lock is asked
 * for as there (#2764); a plain part needs no card, and a decrypted one has its card brought back (#2958).
 */
internal class CardSavers {
    private val savers = MutableStateFlow<Map<Long, CardSave>>(emptyMap())

    fun register(
        messageId: Long,
        save: CardSave,
    ) {
        savers.update { it + (messageId to save) }
    }

    /** Only [save] itself: a card composed again for the same message may have registered its own already. */
    fun unregister(
        messageId: Long,
        save: CardSave,
    ) {
        savers.update { if (it[messageId] === save) it - messageId else it }
    }

    /** The card of [messageId] if it is composed now. */
    fun now(messageId: Long): CardSave? = savers.value[messageId]

    /** The card of [messageId] once it is composed, within [waitMs]; null if it isn't. */
    suspend fun await(
        messageId: Long,
        waitMs: Long,
    ): CardSave? = withTimeoutOrNull(waitMs) { savers.mapNotNull { it[messageId] }.first() }
}
