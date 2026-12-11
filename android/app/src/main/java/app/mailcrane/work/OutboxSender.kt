package app.mailcrane.work

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.CoreEventListener
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.OutboxFailure
import app.mailcrane.core.OutboxStatus
import app.mailcrane.core.SyncEngine
import app.mailcrane.core.SyncErrorKind
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.databasePath
import app.mailcrane.core.nextSentCopyAt
import app.mailcrane.core.outboxAccounts
import app.mailcrane.core.outboxNetworkBack
import app.mailcrane.core.sendOutbox
import app.mailcrane.core.sentCopyAccounts
import dagger.Lazy
import dagger.hilt.android.qualifiers.ApplicationContext
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import java.util.concurrent.ConcurrentHashMap
import javax.inject.Inject
import javax.inject.Singleton

/**
 * Saves [accountId]'s sent copies to its Sent folder (M2-07) by replaying its queued actions on the app's
 * [core] (#1417), so their events reach the lists the app shows: an open Sent list, or an Inbox a woken
 * snooze landed in. Failures wait for the next sync or send. A "sent, but not saved to Sent" row may have
 * left the outbox, so [changed] is told whatever happened (#1358).
 */
internal suspend fun saveSentCopies(
    core: MailboxCore,
    accountId: Long,
    changed: (Long) -> Unit = OutboxChanges::changed,
) {
    try {
        core.replayActionsNow(accountId)
    } finally {
        changed(accountId)
    }
}

/**
 * Sends [accountId]'s outbox with [send] through [sends], and has its interrupted sends checked again before the
 * next pass when this one may have left a message "sending" (#1947 review): the status says some are held, or a store
 * error stopped the pass (a claimed message whose outcome couldn't be recorded stays "sending").
 */
internal suspend fun sendAndCheck(
    sends: AccountSends,
    accountId: Long,
    recover: suspend (Long) -> Unit,
    send: suspend (Long) -> OutboxStatus,
): OutboxStatus =
    sends.send(accountId, recover) {
        try {
            send(it).also { status -> if (status.held > 0u) sends.checkAgain(it) }
        } catch (e: SyncFailure.Failed) {
            if (e.kind == SyncErrorKind.STORAGE) sends.checkAgain(it)
            throw e
        }
    }

/**
 * After a pass (#1974): a Sent copy due later (a message the server holds has its copy saved at its time, a deferred
 * copy at its retry) gets an [OutboxWorker] run then, through [scheduleAt]. Nothing else wakes the app for it: nothing
 * is left to send. The run's unique name is the time, so the same time from every pass makes one run.
 */
internal fun scheduleCopySave(
    status: OutboxStatus?,
    scheduleAt: (Long) -> Unit,
) {
    status?.nextCopyAt?.let(scheduleAt)
}

/**
 * After a save of Sent copies (#1974 review). A copy still due ([stillDue]: the save failed before it could defer
 * it, as when the sign-in failed) gets a background run [soon], which retries with back-off. A copy whose save
 * failed waits for its retry time, which no status read before the save names, so the next copy due later
 * ([next]) gets an [OutboxWorker] run through [scheduleAt]. A read that fails leaves it for the next sync or send.
 */
internal fun wakeForNextCopy(
    stillDue: () -> Boolean,
    next: () -> Long?,
    soon: () -> Unit,
    scheduleAt: (Long) -> Unit,
) {
    try {
        if (stillDue()) soon()
    } catch (_: OutboxFailure) {
        // Read again by the next sync or send.
    }
    val at =
        try {
            next()
        } catch (_: OutboxFailure) {
            return
        }
    at?.let(scheduleAt)
}

/** What [OutboxSender]'s loop does after a pass. */
internal enum class AfterPass { SAVE_AND_STOP, SAVE_AND_WAIT, WAIT }

/**
 * Nothing left: the Sent copies are saved and the loop ends. Only held messages left ("sending", waiting for their
 * Sent check, #1947 review, #1948): the copies of what went out are saved once ([savedWhileHeld] says it's done),
 * and the loop goes on, to check the held ones again; before, copies waited up to a day for them. Otherwise it waits.
 */
internal fun afterPass(
    status: OutboxStatus?,
    savedWhileHeld: Boolean,
): AfterPass =
    when {
        status == null -> AfterPass.WAIT
        status.remaining == 0u -> AfterPass.SAVE_AND_STOP
        status.remaining == status.held && !savedWhileHeld -> AfterPass.SAVE_AND_WAIT
        else -> AfterPass.WAIT
    }

/**
 * Sends the outbox while the app runs (M2-06): on start-up, when the network comes back, after a
 * message is queued, and when the next retry is due. [OutboxWorker] does the same when the app is in
 * the background.
 */
@Singleton
class OutboxSender
    @Inject
    constructor(
        @ApplicationContext private val context: Context,
        private val mailbox: Lazy<MailboxCore>,
    ) {
        private val dbPath = databasePath(context)
        private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        private val loops = ConcurrentHashMap<Long, Job>()
        private val wakeups = ConcurrentHashMap<Long, Channel<Unit>>()

        /** Call once from the Application: recovers interrupted sends, then starts sending. */
        fun start() {
            scope.launch {
                // Before anything sends: a message left "sending" by a stopped app is checked against the
                // Sent folder. Doing this while another sender is busy could resend its message.
                val accounts = accounts()
                if (accounts == null) {
                    // Unreadable now (#792): not "nothing to send". The worker tries again, and every
                    // account's interrupted sends are checked before its first send (#838).
                    ready.complete(Unit)
                    OutboxWorker.schedule(context)
                    return@launch
                }
                // Offline: those messages stay "sending", and are checked again before the next send.
                sends.startUp(accounts) { recover(dbPath, it) }
                ready.complete(Unit)
                accounts.forEach(::kick)
                if (accounts.isNotEmpty()) OutboxWorker.schedule(context)
            }
            val connectivity = context.getSystemService(ConnectivityManager::class.java) ?: return
            // Only a network that comes back after none resets the retry delays (#1307); see NetworkBack.
            val back = NetworkBack<Network>(initiallyOffline = connectivity.activeNetwork == null)
            connectivity.registerDefaultNetworkCallback(
                object : ConnectivityManager.NetworkCallback() {
                    override fun onAvailable(network: Network) {
                        if (back.onAvailable(network)) networkBack() else kickAll()
                    }

                    override fun onLost(network: Network) {
                        back.onLost(network)
                    }
                },
            )
        }

        /**
         * The network came back (#1307): messages waiting out a retry delay because the server couldn't be
         * reached are due now, then every account's outbox is sent. Without that, a message queued offline
         * waited up to 15 minutes more.
         */
        private fun networkBack() {
            scope.launch {
                try {
                    outboxNetworkBack(dbPath)
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    // Unreadable now (or any other failure): the messages keep their delay and go when it's up.
                }
                kickAll()
            }
        }

        /** Sends every account's outbox now. */
        fun kickAll() {
            scope.launch { accounts()?.forEach(::kick) ?: OutboxWorker.schedule(context) }
        }

        /**
         * Sends [accountId]'s outbox now and keeps retrying until it's empty. A running loop is woken
         * rather than restarted: cancelling it mid-send would leave a message "sending".
         */
        fun kick(accountId: Long) {
            val wake = wakeups.computeIfAbsent(accountId) { Channel(Channel.CONFLATED) }
            // Atomic, as kicks come from several threads: never two loops for one account (#838 review).
            loops.compute(accountId) { _, running ->
                if (running?.isActive == true) {
                    wake.trySend(Unit)
                    running
                } else {
                    loop(accountId, wake)
                }
            }
            // New mail gets a request of its own, with no back-off inherited from older mail (#1829), even when
            // the account's loop already runs: the process can die before that loop sends it (#1874 review).
            OutboxWorker.scheduleNew(context)
        }

        private fun loop(
            accountId: Long,
            wake: Channel<Unit>,
        ): Job =
            scope.launch {
                ready.await()
                var savedWhileHeld = false
                while (true) {
                    val status =
                        try {
                            sendAccount(dbPath, accountId)
                        } catch (_: SyncFailure) {
                            null
                        }
                    scheduleCopySave(status) { OutboxWorker.scheduleAt(context, it) }
                    when (afterPass(status, savedWhileHeld)) {
                        AfterPass.SAVE_AND_STOP -> {
                            saveAndWake(accountId)
                            break
                        }
                        AfterPass.SAVE_AND_WAIT -> {
                            saveAndWake(accountId)
                            savedWhileHeld = true
                        }
                        // Queued mail again: its copies are saved once only held mail is left.
                        AfterPass.WAIT -> if (status != null && status.remaining > status.held) savedWhileHeld = false
                    }
                    val now = System.currentTimeMillis()
                    val wait =
                        status?.nextAttemptAt?.let { (it * 1_000 - now).coerceIn(MIN_WAIT_MS, MAX_WAIT_MS) }
                            ?: DEFAULT_WAIT_MS
                    // Woken for new mail: once it has gone, its copy is saved too.
                    if (withTimeoutOrNull(wait) { wake.receive() } != null) savedWhileHeld = false
                }
            }

        /** Saves [accountId]'s Sent copies due now, then wakes for the next one due later (#1974 review). */
        private suspend fun saveAndWake(accountId: Long) {
            try {
                saveSentCopies(mailbox.get(), accountId)
            } finally {
                wakeForNextCopy(
                    stillDue = { accountId in sentCopyAccounts(dbPath) },
                    next = { nextSentCopyAt(dbPath) },
                    soon = { OutboxWorker.schedule(context) },
                    scheduleAt = { OutboxWorker.scheduleAt(context, it) },
                )
            }
        }

        /** Makes sure the outbox is sent at [sendAt] (Unix seconds), even if the app isn't running then. */
        fun sendAt(sendAt: Long) = OutboxWorker.scheduleAt(context, sendAt)

        /** The accounts with queued mail; null when they can't be read, never an empty "nothing queued" (#792). */
        private fun accounts(): List<Long>? =
            try {
                outboxAccounts(dbPath)
            } catch (_: OutboxFailure) {
                null
            }

        private object NoEvents : CoreEventListener {
            override fun onEvent(event: CoreEvent) = Unit
        }

        companion object {
            private const val MIN_WAIT_MS = 5_000L
            private const val DEFAULT_WAIT_MS = 30_000L
            private const val MAX_WAIT_MS = 15 * 60_000L

            /** Opens once start-up recovery has run; every sender in the process waits for it. */
            val ready = CompletableDeferred<Unit>()

            /** Every sender in the process, one at a time per account (#838 review). */
            internal val sends = AccountSends()

            /** Checks [accountId]'s messages left "sending" against its Sent folder. Blocking. */
            private fun recover(
                dbPath: String,
                accountId: Long,
            ) {
                SyncEngine(dbPath, NoEvents).recoverOutbox(accountId)
            }

            /**
             * Sends [accountId]'s outbox, after checking its interrupted sends if that hasn't succeeded yet,
             * never while another sender of the account is busy. [OutboxWorker] sends through here too.
             */
            internal suspend fun sendAccount(
                dbPath: String,
                accountId: Long,
            ): OutboxStatus = sendAndCheck(sends, accountId, { recover(dbPath, it) }) { sendOutbox(dbPath, it) }
        }
    }
