package app.mailcrane.work

import android.content.Context
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.ListenableWorker
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.Operation
import androidx.work.WorkInfo
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.OutboxFailure
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.databasePath
import app.mailcrane.core.nextSentCopyAt
import app.mailcrane.core.outboxAccounts
import app.mailcrane.core.sentCopyAccounts
import dagger.hilt.EntryPoint
import dagger.hilt.InstallIn
import dagger.hilt.android.EntryPointAccessors
import dagger.hilt.components.SingletonComponent
import kotlinx.coroutines.withTimeoutOrNull
import java.util.concurrent.ExecutionException
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Sends the outbox when there is a network, even with the app in the background (M2-06). Retried by
 * WorkManager with back-off while messages are left.
 */
class OutboxWorker(
    context: Context,
    params: WorkerParameters,
) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result {
        // The Application's start-up recovery must finish first (see OutboxSender.start).
        withTimeoutOrNull(READY_TIMEOUT_MS) { OutboxSender.ready.await() } ?: return Result.retry()
        val dbPath = databasePath(applicationContext)
        return outboxWork(
            accounts = { outboxAccounts(dbPath) },
            // Under the same per-account lock as the app's send loops (#838 review).
            send = { account ->
                val status = OutboxSender.sendAccount(dbPath, account)
                // A hold this pass handed over has its copy saved at its time (#1974).
                scheduleCopySave(status) { scheduleCopyAt(applicationContext, it) }
                status.remaining
            },
            copyAccounts = { sentCopyAccounts(dbPath) },
            save = { account ->
                val mailbox = EntryPointAccessors.fromApplication(applicationContext, Deps::class.java).mailbox()
                saveSentCopies(mailbox, account)
            },
            nextCopyAt = { nextSentCopyAt(dbPath) },
            wakeAt = { scheduleCopyAt(applicationContext, it) },
            ownAt = tags.firstOrNull { it.startsWith(COPY_AT_TAG) }?.removePrefix(COPY_AT_TAG)?.toLongOrNull(),
            attempt = runAttemptCount,
        )
    }

    /** The app's core, for saving Sent copies on it (#1974), as the send loop does. */
    @EntryPoint
    @InstallIn(SingletonComponent::class)
    interface Deps {
        fun mailbox(): MailboxCore
    }

    companion object {
        private const val NAME = "outbox"
        internal const val NEW_NAME = "outbox-new"
        private const val READY_TIMEOUT_MS = 60_000L

        /** Tags a [scheduleCopyAt] run with its time, for it to know its own (#1974 review). */
        private const val COPY_AT_TAG = "outbox-copy-at:"

        /**
         * Runs the job at [sendAt] (Unix seconds) once there is a network, for a scheduled message. Not an exact
         * alarm (that needs a special permission): Android may run it a little late.
         */
        fun scheduleAt(
            context: Context,
            sendAt: Long,
        ) = enqueueAt(context, sendAt, "$NAME-at-$sendAt", tag = null)

        /**
         * Runs the job at [copyAt] (Unix seconds) once there is a network, for a Sent copy due then (#1974: the run
         * saves the copies due, [outboxWork]). Under its own name and tag, apart from [scheduleAt]'s, so the run
         * knows it was started for a copy and reports only the copy's result (#1974 review), and a scheduled
         * message's run at the same second is never dropped by KEEP.
         */
        fun scheduleCopyAt(
            context: Context,
            copyAt: Long,
        ) = enqueueAt(context, copyAt, "$NAME-copy-at-$copyAt", tag = "$COPY_AT_TAG$copyAt")

        private fun enqueueAt(
            context: Context,
            at: Long,
            name: String,
            tag: String?,
        ) {
            val delayMs = (at * 1_000 - System.currentTimeMillis()).coerceAtLeast(0)
            val request =
                OneTimeWorkRequestBuilder<OutboxWorker>()
                    .setInitialDelay(delayMs, TimeUnit.MILLISECONDS)
                    .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
                    .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 30, TimeUnit.SECONDS)
                    .apply { tag?.let(::addTag) }
                    .build()
            WorkManager.getInstance(context).enqueueUniqueWork(name, ExistingWorkPolicy.KEEP, request)
        }

        /** Runs the job once there is a network; does nothing if it's already waiting. */
        fun schedule(context: Context) = enqueue(context, NAME)

        /**
         * Runs the job once there is a network for mail just queued (#1829), under its own unique name, so the
         * new mail never waits out the back-off of an [schedule] request that keeps failing for older mail: a
         * fresh request starts with no back-off. Two outbox jobs may run at once safely: every send goes
         * through [OutboxSender.sendAccount] under the per-account lock (#838 review), as [scheduleAt]'s jobs
         * already do beside [schedule]'s.
         *
         * An earlier request under this name that has failed itself and waits out its back-off, with its next
         * run more than [REPLACE_MARGIN_MS] away, is replaced by a fresh one (#1874 review): it retries whenever
         * mail is left, a message scheduled for later included, so keeping it would hold the new mail for up to
         * hours. One that runs, is still on its first attempt, or is due within the margin is kept
         * ([newRequestPolicy]): the running one reads the queued accounts again after each pass ([outboxWork])
         * and retries if any are left, so mail queued while it lives is still sent. The margin keeps the replace
         * from cancelling a request that starts between the read and the enqueue (a cancelled send can leave a
         * message "sending"). Never a plain REPLACE, nor APPEND_OR_REPLACE (an appended request waits behind a
         * retrying one, and builds chains, #1830).
         *
         * Reads the state without blocking and enqueues once it is read. One decision at a time in the process:
         * a call made while one is in flight does nothing, as the request that decision leaves (kept or fresh)
         * sends this mail too; otherwise two calls could both replace, the second cancelling the first's fresh
         * request as it runs.
         */
        fun scheduleNew(context: Context) {
            if (!deciding.compareAndSet(false, true)) return
            try {
                val work = WorkManager.getInstance(context)
                val infos = work.getWorkInfosForUniqueWork(NEW_NAME)
                infos.addListener(
                    {
                        try {
                            val policy =
                                try {
                                    newRequestPolicy(infos.get(), System.currentTimeMillis())
                                } catch (_: ExecutionException) {
                                    ExistingWorkPolicy.KEEP
                                } catch (_: InterruptedException) {
                                    Thread.currentThread().interrupt()
                                    ExistingWorkPolicy.KEEP
                                }
                            // The next decision reads the state once this enqueue has landed.
                            val result = enqueue(work, NEW_NAME, policy).result
                            result.addListener({ deciding.set(false) }, Runnable::run)
                        } catch (e: RuntimeException) {
                            deciding.set(false)
                            throw e
                        }
                    },
                    // On the thread that read it: enqueueing never blocks.
                    Runnable::run,
                )
            } catch (e: RuntimeException) {
                deciding.set(false)
                throw e
            }
        }

        /** A [scheduleNew] decision is in flight. */
        private val deciding = AtomicBoolean(false)

        private fun enqueue(
            context: Context,
            name: String,
        ) {
            enqueue(WorkManager.getInstance(context), name, ExistingWorkPolicy.KEEP)
        }

        private fun enqueue(
            work: WorkManager,
            name: String,
            policy: ExistingWorkPolicy,
        ): Operation {
            val request =
                OneTimeWorkRequestBuilder<OutboxWorker>()
                    .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
                    .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 30, TimeUnit.SECONDS)
                    .build()
            return work.enqueueUniqueWork(name, policy, request)
        }
    }
}

/** How far off a backing-off request's next run must be for [OutboxWorker.scheduleNew] to replace it. */
internal const val REPLACE_MARGIN_MS = 10_000L

/**
 * How [OutboxWorker.scheduleNew] enqueues beside the requests [infos] under its name, at [nowMs] (#1874 review):
 * REPLACE when one waits out its own back-off (ENQUEUED after at least one run) with its next run more than
 * [REPLACE_MARGIN_MS] away, and none runs; otherwise KEEP.
 */
internal fun newRequestPolicy(
    infos: List<WorkInfo>,
    nowMs: Long,
): ExistingWorkPolicy {
    val backingOff =
        infos.any {
            it.state == WorkInfo.State.ENQUEUED &&
                it.runAttemptCount > 0 &&
                it.nextScheduleTimeMillis > nowMs + REPLACE_MARGIN_MS
        }
    val pendingSoon =
        infos.any {
            it.state == WorkInfo.State.RUNNING ||
                (it.state == WorkInfo.State.ENQUEUED && it.nextScheduleTimeMillis <= nowMs + REPLACE_MARGIN_MS)
        }
    return if (backingOff && !pendingSoon) ExistingWorkPolicy.REPLACE else ExistingWorkPolicy.KEEP
}

/** Most send passes in one run of [outboxWork]. */
private const val MAX_PASSES = 3

/**
 * Retries of a copy wake whose save left its copy due (#1974 review): the save couldn't reach the server, and nothing
 * deferred the copy. At [OutboxWorker]'s back-off (30 s, doubling), 8 retries cover about two hours, as the store's
 * `COPY_WAKE_ATTEMPTS` does for copies whose save failed; after that the next sync or send saves it.
 */
internal const val COPY_RUN_RETRIES = 8

/**
 * One background outbox run (#1829): sends every account with queued mail ([sendAll]), then saves the Sent copies
 * due now with [save], for each of [copyAccounts] (#1974), whatever is still queued: a run at a held message's time
 * is there for its copy, and mail scheduled for later must not hold it back. Then the next copy due later
 * ([nextCopyAt]: a held one, or one whose save failed and waits for its retry) gets a run at its time through
 * [wakeAt], also when this run found none due yet (a clock moved back makes a run come early). When that time is
 * the run's own ([ownAt]), which can't be enqueued again while it runs, the run retries instead.
 *
 * A run started for a copy ([ownAt] set, [OutboxWorker.scheduleCopyAt]) reports only its copy's result (#1974
 * review): mail still queued has its own outbox requests retrying for it, so up to [COPY_RUN_RETRIES] copy wakes
 * never back off beside them. Such a run retries when a copy is still due after the saves (the save couldn't reach
 * the server, which `replayActionsNow` reports to no one, and nothing deferred the copy), while its [attempt] is
 * below [COPY_RUN_RETRIES]; an account waiting for sign-in is retried as long, then left to the next sync or send.
 * Any other run never retries for its copies: a failed save or read leaves them for the next run, sync or send.
 */
internal suspend fun outboxWork(
    accounts: suspend () -> List<Long>,
    send: suspend (Long) -> UInt,
    copyAccounts: suspend () -> List<Long> = { emptyList() },
    save: suspend (Long) -> Unit = {},
    nextCopyAt: suspend () -> Long? = { null },
    wakeAt: (Long) -> Unit = {},
    ownAt: Long? = null,
    attempt: Int = 0,
): ListenableWorker.Result {
    val sent = sendAll(accounts, send)
    val again = saveDueCopies(copyAccounts, save, nextCopyAt, wakeAt, ownAt, attempt)
    return when {
        again -> ListenableWorker.Result.retry()
        ownAt != null -> ListenableWorker.Result.success()
        else -> sent
    }
}

/**
 * [outboxWork]'s sends: every account with queued mail, then reads the accounts again and sends those queued
 * meanwhile (whose own request KEEP may have dropped), an account already sent this run included, for at most
 * [MAX_PASSES] passes. An account whose send left mail (waiting out its retry delay) or threw isn't sent again in
 * this run. `success()` only when every send left nothing and the outbox reads empty; otherwise `retry()`, as when
 * the accounts can't be read. "Left" is a flag, never a sum that could wrap.
 */
private suspend fun sendAll(
    accounts: suspend () -> List<Long>,
    send: suspend (Long) -> UInt,
): ListenableWorker.Result {
    // Accounts whose send left mail or failed: they wait for the retry.
    val waiting = mutableSetOf<Long>()
    for (pass in 0..MAX_PASSES) {
        val queued =
            try {
                accounts()
            } catch (_: OutboxFailure) {
                return ListenableWorker.Result.retry()
            }
        val toSend = queued.filter { it !in waiting }
        // The read after the last pass only checks: anything new then waits for the retry.
        if (toSend.isEmpty() || pass == MAX_PASSES) {
            val done = waiting.isEmpty() && queued.isEmpty()
            return if (done) ListenableWorker.Result.success() else ListenableWorker.Result.retry()
        }
        for (account in toSend) {
            val left =
                try {
                    send(account)
                } catch (_: SyncFailure) {
                    1u
                }
            if (left != 0u) waiting += account
        }
    }
    return ListenableWorker.Result.retry()
}

/**
 * [outboxWork]'s save of the Sent copies due now and wake-up for the next (#1974). True when the run must retry to
 * come back for a copy: the next is due at its own time, or, for a copy wake below [COPY_RUN_RETRIES] attempts, a
 * copy is still due after the saves.
 */
private suspend fun saveDueCopies(
    copyAccounts: suspend () -> List<Long>,
    save: suspend (Long) -> Unit,
    nextCopyAt: suspend () -> Long?,
    wakeAt: (Long) -> Unit,
    ownAt: Long?,
    attempt: Int,
): Boolean {
    val accounts =
        try {
            copyAccounts()
        } catch (_: OutboxFailure) {
            emptyList()
        }
    for (account in accounts) {
        try {
            save(account)
        } catch (_: SyncFailure) {
            // Left pending: its retry time gets a run below, or the next sync or send saves it.
        }
    }
    // Read only when a copy wake may retry: an account saved but still listed wasn't reached.
    val stillDue =
        ownAt != null &&
            attempt < COPY_RUN_RETRIES &&
            accounts.isNotEmpty() &&
            try {
                copyAccounts().isNotEmpty()
            } catch (_: OutboxFailure) {
                false
            }
    val next =
        try {
            nextCopyAt()
        } catch (_: OutboxFailure) {
            null
        } ?: return stillDue
    if (next == ownAt) return true
    wakeAt(next)
    return stillDue
}
