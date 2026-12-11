package app.mailcrane.core

import app.mailcrane.work.OutboxSender
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * Answering a calendar invite (#263): the core builds the iMIP reply and queues it to the organiser through the
 * outbox, so Undo send applies. An interface so the invite card can be tested with a fake.
 */
interface InviteCore {
    /**
     * Queues [answer] to the invite in message [messageId] of account [accountId], sent after [delaySecs] (0: at
     * once). [text] is the reply's subject and text part, in the app's words ("Accepted: Team sync"). Returns the
     * outbox id for [undo]. Nothing is sent when it throws.
     * @throws InviteFailure
     */
    suspend fun reply(
        accountId: Long,
        messageId: Long,
        answer: InviteAnswer,
        text: String,
        delaySecs: Int,
    ): Long

    /** Takes reply [outboxId] back out of the outbox; false when it's too late (it started sending). */
    suspend fun undo(outboxId: Long): Boolean
}

class UniffiInviteCore(
    private val dbPath: String,
    private val outbox: OutboxSender? = null,
    private val io: CoroutineDispatcher = Dispatchers.IO,
) : InviteCore {
    override suspend fun reply(
        accountId: Long,
        messageId: Long,
        answer: InviteAnswer,
        text: String,
        delaySecs: Int,
    ): Long {
        val delay = delaySecs.coerceAtLeast(0)
        val id = withContext(io) { replyToInvite(dbPath, messageId, answer, text, delay.toUInt()) }
        // As compose's send: the account's loop takes it when its delay is up, and a held one also gets a job at
        // its time, which still runs if the app has gone by then.
        outbox?.kick(accountId)
        if (delay > 0) outbox?.sendAt(System.currentTimeMillis() / 1_000 + delay)
        return id
    }

    override suspend fun undo(outboxId: Long): Boolean =
        try {
            withContext(io) { undoInviteReply(dbPath, outboxId) }
        } catch (_: InviteFailure) {
            false
        }
}
