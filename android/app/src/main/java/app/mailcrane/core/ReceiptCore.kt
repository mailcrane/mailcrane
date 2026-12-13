package app.mailcrane.core

import app.mailcrane.work.OutboxSender
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext

/**
 * The reader's answer to a read receipt request (#264, RFC 8098): Send queues the receipt in the outbox, Don't send
 * sends nothing; either way the message isn't asked again. Only a tap calls these: nothing sends a receipt because
 * a message was opened, synced or notified. An interface so the banner can be tested with a fake.
 */
interface ReceiptCore {
    /** Queues the read receipt for message [messageId] of account [accountId]. @throws ReceiptFailure */
    suspend fun send(
        accountId: Long,
        messageId: Long,
    )

    /** Turns down message [messageId]'s request, and tells account [accountId]'s server soon. @throws ReceiptFailure */
    suspend fun decline(
        accountId: Long,
        messageId: Long,
    )
}

class UniffiReceiptCore(
    private val dbPath: String,
    private val outbox: OutboxSender? = null,
    private val io: CoroutineDispatcher = Dispatchers.IO,
    // Pushes the account's local changes soon: either answer's $MDNSent flag (#2069 review), as UniffiComposeCore does.
    private val pushLocalChanges: (accountId: Long) -> Unit = {},
    // Seams for tests: the FFI calls, and waking the outbox.
    private val queue: (String, Long) -> Unit = ::sendReadReceipt,
    private val turnDown: (String, Long) -> Unit = ::declineReadReceipt,
    private val wake: (accountId: Long) -> Unit = { outbox?.kick(it) },
) : ReceiptCore {
    override suspend fun send(
        accountId: Long,
        messageId: Long,
    ) {
        // Not cancellable: once the core has queued the receipt, the outbox must hear of it, as for an invite's
        // answer (#2039 review). Offline, it waits in the outbox and goes on a later run, after a restart too.
        withContext(NonCancellable) {
            withContext(io) { queue(dbPath, messageId) }
            try {
                wake(accountId)
            } catch (_: Exception) {
                // It's queued, so not a refusal: the outbox sends it on its next run.
            }
            // The message's $MDNSent flag too (#2069 review): a receipt has no Sent copy, so the outbox run's copy
            // pass, which used to push it, doesn't run for it.
            try {
                pushLocalChanges(accountId)
            } catch (_: Exception) {
                // Queued: the next sync pushes it.
            }
        }
    }

    override suspend fun decline(
        accountId: Long,
        messageId: Long,
    ) {
        // Not cancellable, as send: once the core has queued the flag, the push must hear of it. Without the push,
        // other devices keep asking until the next sync.
        withContext(NonCancellable) {
            withContext(io) { turnDown(dbPath, messageId) }
            try {
                pushLocalChanges(accountId)
            } catch (_: Exception) {
                // It's queued, so not a refusal: the next sync pushes it.
            }
        }
    }
}
