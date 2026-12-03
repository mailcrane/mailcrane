package app.mailcrane.work

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.CoreEventListener
import app.mailcrane.core.OutboxFailure
import app.mailcrane.core.OutboxStatus
import app.mailcrane.core.SyncEngine
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.databasePath
import app.mailcrane.core.outboxAccounts
import app.mailcrane.core.outboxNetworkBack
import app.mailcrane.core.sendOutbox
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
 * Sends the outbox while the app runs (M2-06): on start-up, when the network comes back, after a
 * message is queued, and when the next retry is due. [OutboxWorker] does the same when the app is in
 * the background.
 */
@Singleton
class OutboxSender
    @Inject
    constructor(
        @ApplicationContext private val context: Context,
    ) {
        private val dbPath = databasePath(context)
        private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        private val loops = ConcurrentHashMap<Long, Job>()
        private val wakeups = ConcurrentHashMap<Long, Channel<Unit>>()
        private val copies by lazy { SyncEngine(dbPath, NoEvents) }

        // Whether the device was last seen with no network; see start().
        @Volatile private var offline = false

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
            // Only a network that comes back after none resets the retry delays (#1307 review): the callback
            // also fires when it's registered and when the default network changes (Wi-Fi to mobile), and
            // resetting then would retry a down server every 30 seconds instead of backing off.
            offline = connectivity.activeNetwork == null
            connectivity.registerDefaultNetworkCallback(
                object : ConnectivityManager.NetworkCallback() {
                    override fun onAvailable(network: Network) {
                        if (offline) {
                            offline = false
                            networkBack()
                        } else {
                            kickAll()
                        }
                    }

                    override fun onLost(network: Network) {
                        offline = true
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
            var started = false
            loops.compute(accountId) { _, running ->
                if (running?.isActive == true) {
                    wake.trySend(Unit)
                    running
                } else {
                    started = true
                    loop(accountId, wake)
                }
            }
            if (started) OutboxWorker.schedule(context)
        }

        private fun loop(
            accountId: Long,
            wake: Channel<Unit>,
        ): Job =
            scope.launch {
                ready.await()
                while (true) {
                    val status =
                        try {
                            sendAccount(dbPath, accountId)
                        } catch (_: SyncFailure) {
                            null
                        }
                    if (status != null && status.remaining == 0u) {
                        // Sent: save copies to the Sent folder (M2-07). Failures wait for the next sync.
                        try {
                            copies.replayActions(accountId)
                        } catch (_: SyncFailure) {
                            // Retried by the next sync or send.
                        }
                        break
                    }
                    val now = System.currentTimeMillis()
                    val wait =
                        status?.nextAttemptAt?.let { (it * 1_000 - now).coerceIn(MIN_WAIT_MS, MAX_WAIT_MS) }
                            ?: DEFAULT_WAIT_MS
                    withTimeoutOrNull(wait) { wake.receive() }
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
            ): OutboxStatus = sends.send(accountId, { recover(dbPath, it) }) { sendOutbox(dbPath, it) }
        }
    }
