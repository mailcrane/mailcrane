package app.mailcrane.core

import app.mailcrane.work.OutboxSender
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext

/**
 * Answering a calendar invite (#263): the core builds the iMIP reply and queues it to the organiser through the
 * outbox, so Undo send applies. An interface so the invite card can be tested with a fake.
 */
interface InviteCore {
    /**
     * Queues [answer] to the invite in message [messageId] of account [accountId], sent after [delaySecs] (0: at
     * once). [text] is the reply's subject and text part, in the app's words ("Accepted: Team sync"). Returns the
     * outbox id for [undo]. Nothing is queued when it throws.
     * @throws InviteFailure
     */
    suspend fun reply(
        accountId: Long,
        messageId: Long,
        answer: InviteAnswer,
        text: String,
        delaySecs: Int,
    ): Long

    /** Takes reply [outboxId] back out of the outbox. */
    suspend fun undo(outboxId: Long): InviteUndoOutcome
}

/** What became of an invite reply's Undo. */
enum class InviteUndoOutcome {
    /** Taken out of the outbox: nothing goes to the organiser. */
    UNDONE,

    /** It had started sending. */
    TOO_LATE,

    /** The store failed, so nothing changed: the reply is still queued and will be sent. */
    FAILED,
}

class UniffiInviteCore(
    private val dbPath: String,
    private val outbox: OutboxSender? = null,
    private val io: CoroutineDispatcher = Dispatchers.IO,
    // Seams for tests: the FFI calls, and waking the outbox (#2039 self-review).
    private val queueReply: (String, Long, InviteAnswer, String, UInt) -> Long = ::replyToInvite,
    private val takeBack: (String, Long) -> Boolean = ::undoInviteReply,
    private val wake: (accountId: Long, delaySecs: Int) -> Unit = { accountId, delaySecs ->
        // As compose's send: the account's loop takes it when its delay is up, and a held one also gets a job
        // at its time, which still runs if the app has gone by then.
        outbox?.kick(accountId)
        if (delaySecs > 0) outbox?.sendAt(System.currentTimeMillis() / 1_000 + delaySecs)
    },
) : InviteCore {
    override suspend fun reply(
        accountId: Long,
        messageId: Long,
        answer: InviteAnswer,
        text: String,
        delaySecs: Int,
    ): Long {
        val delay = delaySecs.coerceAtLeast(0)
        // Not cancellable: once the core has queued the reply, the outbox must hear of it (#2039 review).
        return withContext(NonCancellable) {
            val id = withContext(io) { queueReply(dbPath, messageId, answer, text, delay.toUInt()) }
            try {
                wake(accountId, delay)
            } catch (_: Exception) {
                // The reply is queued, so it's not a refusal: the outbox sends it on its next run (#2039 self-review).
            }
            id
        }
    }

    override suspend fun undo(outboxId: Long): InviteUndoOutcome =
        try {
            if (withContext(
                    io,
                ) { takeBack(dbPath, outboxId) }
            ) {
                InviteUndoOutcome.UNDONE
            } else {
                InviteUndoOutcome.TOO_LATE
            }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            // Storage, or a UniFFI internal error: the row is untouched, never a crash (#2039 review).
            InviteUndoOutcome.FAILED
        }
}
