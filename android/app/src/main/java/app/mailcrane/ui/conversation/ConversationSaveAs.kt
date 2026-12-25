package app.mailcrane.ui.conversation

import androidx.compose.runtime.Stable
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.snapshotFlow
import app.mailcrane.ui.message.isProtectedPart
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeoutOrNull
import java.io.File

/** How long a save-as result waits for its card to be composed again after a restore (#1871). */
internal const val CARD_RETURN_WAIT_MS = 10_000L

/** A conversation's save target: the message, then its part (a part id can itself hold a `/`, `pgp/1.2`). */
internal fun saveTarget(
    messageId: Long,
    partId: String,
): String = "$messageId/$partId"

/** The message and the part of a [saveTarget], or null if it isn't one. */
internal fun parseSaveTarget(target: String): Pair<Long, String>? {
    val slash = target.indexOf('/')
    if (slash < 0) return null
    val id = target.substring(0, slash).toLongOrNull() ?: return null
    return id to target.substring(slash + 1)
}

/**
 * The expanded cards' attachment files, by message (#1871 review). A conversation has one save-as picker at its
 * own level, always composed, rather than one per card: after a process death only the newest and unread
 * messages come back expanded, and a card off screen isn't composed, so a card's own picker could miss its
 * result and the save would end in silence. A plain part needs no card: the core writes it from the message and
 * part alone. A decrypted part does, so its result waits a little for its card and says "can't save" if the card
 * doesn't come back.
 */
@Stable
internal class CardFiles {
    private val files = mutableStateMapOf<Long, suspend (partId: String) -> File?>()

    fun register(
        messageId: Long,
        file: suspend (partId: String) -> File?,
    ) {
        files[messageId] = file
    }

    /** Only [file] itself: a card composed again for the same message may have registered its own already. */
    fun unregister(
        messageId: Long,
        file: suspend (partId: String) -> File?,
    ) {
        if (files[messageId] === file) files.remove(messageId)
    }

    /**
     * The file of [target]'s part: written by its card if it is composed, by [plain] (the core, with no card) if
     * the part isn't decrypted, or else by its card once back within [waitMs]; null if it isn't.
     */
    suspend fun file(
        target: String,
        plain: suspend (messageId: Long, partId: String) -> File?,
        waitMs: Long = CARD_RETURN_WAIT_MS,
    ): File? {
        val (messageId, partId) = parseSaveTarget(target) ?: return null
        files[messageId]?.let { return it(partId) }
        if (!isProtectedPart(partId)) return plain(messageId, partId)
        val card = withTimeoutOrNull(waitMs) { snapshotFlow { files[messageId] }.filterNotNull().first() }
        return card?.invoke(partId)
    }
}
