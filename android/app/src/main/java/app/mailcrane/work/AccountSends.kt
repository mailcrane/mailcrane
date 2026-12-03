package app.mailcrane.work

import app.mailcrane.core.SyncFailure
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import java.util.concurrent.ConcurrentHashMap

/**
 * One sender at a time per account, and each account's interrupted sends checked before its first send
 * (#838 review). Checking puts a message left "sending" back in the queue unless it is in Sent, so it
 * must never run while another sender of the same account is mid-send: that message would go out twice.
 * The send loops of [OutboxSender] and [OutboxWorker] both go through [send], under the same lock.
 * Each send attempt then tells [changed], [OutboxChanges] in the app, so an open Outbox re-reads (#1358).
 */
internal class AccountSends(
    private val changed: (Long) -> Unit = OutboxChanges::changed,
) {
    private val locks = ConcurrentHashMap<Long, Mutex>()
    private val recovered: MutableSet<Long> = ConcurrentHashMap.newKeySet()

    // Accounts listed at start-up whose check failed (offline, say). Once start-up has read the accounts,
    // an account it didn't list had nothing queued or sending, so nothing to check.
    private val owed: MutableSet<Long> = ConcurrentHashMap.newKeySet()

    @Volatile private var startUpRead = false

    /** Start-up read [listed], every account with mail queued or sending: checks each one now. */
    suspend fun startUp(
        listed: List<Long>,
        recover: suspend (Long) -> Unit,
    ) {
        owed += listed
        for (account in listed) lock(account).withLock { tryRecover(account, recover) }
        startUpRead = true
    }

    /**
     * Sends [accountId]'s outbox with [send], after checking its interrupted sends with [recover] if that
     * hasn't succeeded yet in this process. A failed check is tried again next time; queued mail is sent
     * meanwhile, since a message left "sending" isn't picked up until it is checked. Afterwards, sent,
     * failed or thrown, the account's outbox is marked changed.
     */
    suspend fun <T> send(
        accountId: Long,
        recover: suspend (Long) -> Unit,
        send: suspend (Long) -> T,
    ): T =
        lock(accountId).withLock {
            if (needsRecovery(accountId)) tryRecover(accountId, recover)
            try {
                send(accountId)
            } finally {
                changed(accountId)
            }
        }

    private fun needsRecovery(accountId: Long): Boolean = accountId !in recovered && (!startUpRead || accountId in owed)

    /** Marked done only once [recover] returns; a failure leaves it to the next send. */
    private suspend fun tryRecover(
        accountId: Long,
        recover: suspend (Long) -> Unit,
    ) {
        try {
            recover(accountId)
        } catch (_: SyncFailure) {
            return
        }
        recovered += accountId
        owed -= accountId
    }

    private fun lock(accountId: Long): Mutex = locks.computeIfAbsent(accountId) { Mutex() }
}
