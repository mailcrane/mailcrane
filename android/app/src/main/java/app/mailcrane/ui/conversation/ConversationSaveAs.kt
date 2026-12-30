package app.mailcrane.ui.conversation

import app.mailcrane.core.AttachmentInfo
import app.mailcrane.ui.message.SaveTarget
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.mapNotNull
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.withTimeoutOrNull
import java.io.File
import java.util.concurrent.atomic.AtomicBoolean

/** How long a save-as result waits for its card to be composed again after a restore (#1871). */
internal const val CARD_RETURN_WAIT_MS = 10_000L

/** A card's Save as: its message's view model writes [attachment] and copies it into [target] (#2764). */
internal typealias CardSave = (attachment: AttachmentInfo, target: SaveTarget) -> Unit

/**
 * How long a save-as result waits, at most, for the cards still saving before it brings its own on screen (#2958): long
 * enough to answer the screen lock. Past it this save gives up, rather than scroll the other away and drop it.
 */
internal const val CARD_SAVE_WAIT_MS = 60_000L

/**
 * The saves handed to a card and not over yet (#2958). Scrolling such a card away would drop its save, or the screen
 * lock it waits for. A save is over once its document is copied into or removed, or its screen lock closed with no
 * answer, which may never come.
 */
internal class CardSaves {
    private val running = MutableStateFlow(0)

    /** Hands [attachment] to [card], and counts it as running until it's done with [target]. */
    fun hand(
        card: CardSave,
        attachment: AttachmentInfo,
        target: SaveTarget,
    ) {
        running.update { it + 1 }
        card(attachment, Counted(target))
    }

    /** Waits until no card is saving, [waitMs] at most: false if one still is. */
    suspend fun awaitNone(waitMs: Long): Boolean = withTimeoutOrNull(waitMs) { running.first { it == 0 } } != null

    private inner class Counted(
        private val target: SaveTarget,
    ) : SaveTarget {
        private val over = AtomicBoolean()

        private fun end() {
            if (over.compareAndSet(false, true)) running.update { it - 1 }
        }

        override suspend fun copy(file: File): Boolean = target.copy(file).also { if (it) end() }

        override suspend fun remove() =
            try {
                target.remove()
            } finally {
                end()
            }

        override fun promptClosed() {
            target.promptClosed()
            end()
        }
    }
}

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

    /** Waits until [take] accepts [messageId]'s card: asked now, and at each change of the composed cards. */
    suspend fun first(
        messageId: Long,
        take: (CardSave) -> Boolean,
    ) {
        savers.first { now(messageId)?.let(take) == true }
    }
}
