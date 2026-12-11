package app.mailcrane.work

import app.mailcrane.core.SyncFailure
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import java.util.concurrent.ConcurrentHashMap
import javax.inject.Qualifier

/**
 * One sender at a time per account, and each account's interrupted sends checked before its first send
 * (#838 review). Checking puts a message left "sending" back in the queue unless it is in Sent, so it
 * must never run while another sender of the same account is mid-send: that message would go out twice.
 * The send loops of [OutboxSender] and [OutboxWorker] both go through [send], under the same lock.
 * Each send attempt tells [changed], [OutboxChanges] in the app, as it starts and when it ends, so an open Outbox
 * re-reads (#1358, #1314), and [active] says which accounts have one running, for the mailbox's "Sending" strip.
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

    private val running = MutableStateFlow<Set<Long>>(emptySet())

    /**
     * The accounts with a send attempt running now (#1314), once their check of interrupted sends has succeeded:
     * until then a row left "sending" may be stale, not going out, and the screens would count it as sent. A failed
     * check means the server couldn't be reached, so that attempt's sends are unlikely to get further either.
     */
    val active: StateFlow<Set<Long>> = running.asStateFlow()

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
     * meanwhile, since a message left "sending" isn't picked up until it is checked. Once checked, the account is
     * in [active] until the end, sent, failed or thrown, and its outbox is marked changed at both (#1314).
     */
    suspend fun <T> send(
        accountId: Long,
        recover: suspend (Long) -> Unit,
        send: suspend (Long) -> T,
    ): T =
        lock(accountId).withLock {
            try {
                if (needsRecovery(accountId)) tryRecover(accountId, recover)
                if (!needsRecovery(accountId)) running.update { it + accountId }
                changed(accountId)
                send(accountId)
            } finally {
                // Out of [active] first, so the re-read the change starts sees the attempt ended.
                running.update { it - accountId }
                changed(accountId)
            }
        }

    /**
     * A send left a message "sending" that this process isn't sending (#1947 review): held while its Sent check got
     * no answer, or one whose outcome couldn't be recorded. [accountId]'s interrupted sends are checked again before
     * its next send, as a check that succeeded earlier won't have seen it. Call it from inside [send].
     */
    fun checkAgain(accountId: Long) {
        recovered -= accountId
        owed += accountId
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

/** Marks the injected [AccountSends.active] of the app's senders, so screens and tests can supply their own (#1314). */
@Qualifier
@Retention(AnnotationRetention.BINARY)
annotation class SendingAccounts
