package app.mailcrane.work

import android.content.Context
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.ListenableWorker
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkInfo
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import app.mailcrane.core.OutboxFailure
import app.mailcrane.core.SyncFailure
import app.mailcrane.core.databasePath
import app.mailcrane.core.outboxAccounts
import kotlinx.coroutines.withTimeoutOrNull
import java.util.concurrent.ExecutionException
import java.util.concurrent.TimeUnit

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
            send = { OutboxSender.sendAccount(dbPath, it).remaining },
        )
    }

    companion object {
        private const val NAME = "outbox"
        internal const val NEW_NAME = "outbox-new"
        private const val READY_TIMEOUT_MS = 60_000L

        /**
         * Runs the job at [sendAt] (Unix seconds) once there is a network, for a scheduled message. Not an
         * exact alarm (that needs a special permission): Android may run it a little late.
         */
        fun scheduleAt(
            context: Context,
            sendAt: Long,
        ) {
            val delayMs = (sendAt * 1_000 - System.currentTimeMillis()).coerceAtLeast(0)
            val request =
                OneTimeWorkRequestBuilder<OutboxWorker>()
                    .setInitialDelay(delayMs, TimeUnit.MILLISECONDS)
                    .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
                    .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 30, TimeUnit.SECONDS)
                    .build()
            WorkManager.getInstance(context).enqueueUniqueWork("$NAME-at-$sendAt", ExistingWorkPolicy.KEEP, request)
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
         * An earlier request under this name that has failed itself and waits out its back-off is replaced by
         * a fresh one (#1874 review): it retries whenever mail is left, a message scheduled for later included,
         * so keeping it would hold the new mail for up to hours. One that runs or is still on its first attempt
         * is kept ([newRequestPolicy]): the running one reads the queued accounts again after each pass
         * ([outboxWork]) and retries if any are left, so mail queued while it lives is still sent. Never a plain
         * REPLACE (it can cancel a running send, leaving a message "sending"), nor APPEND_OR_REPLACE (an appended
         * request waits behind a retrying one, and builds chains, #1830).
         *
         * Reads the request's state without blocking and enqueues once it is read. A waiting request that starts
         * in between is still replaced: the window is only the read.
         */
        fun scheduleNew(context: Context) {
            val work = WorkManager.getInstance(context)
            val infos = work.getWorkInfosForUniqueWork(NEW_NAME)
            infos.addListener(
                {
                    val policy =
                        try {
                            newRequestPolicy(infos.get())
                        } catch (_: ExecutionException) {
                            ExistingWorkPolicy.KEEP
                        } catch (_: InterruptedException) {
                            Thread.currentThread().interrupt()
                            ExistingWorkPolicy.KEEP
                        }
                    enqueue(work, NEW_NAME, policy)
                },
                // On the thread that read it: enqueueing never blocks.
                Runnable::run,
            )
        }

        private fun enqueue(
            context: Context,
            name: String,
        ) = enqueue(WorkManager.getInstance(context), name, ExistingWorkPolicy.KEEP)

        private fun enqueue(
            work: WorkManager,
            name: String,
            policy: ExistingWorkPolicy,
        ) {
            val request =
                OneTimeWorkRequestBuilder<OutboxWorker>()
                    .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
                    .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 30, TimeUnit.SECONDS)
                    .build()
            work.enqueueUniqueWork(name, policy, request)
        }
    }
}

/**
 * How [OutboxWorker.scheduleNew] enqueues beside the requests [infos] under its name (#1874 review): REPLACE when
 * one waits out its own back-off (ENQUEUED after at least one run) and none runs; otherwise KEEP.
 */
internal fun newRequestPolicy(infos: List<WorkInfo>): ExistingWorkPolicy {
    val backingOff = infos.any { it.state == WorkInfo.State.ENQUEUED && it.runAttemptCount > 0 }
    val running = infos.any { it.state == WorkInfo.State.RUNNING }
    return if (backingOff && !running) ExistingWorkPolicy.REPLACE else ExistingWorkPolicy.KEEP
}

/** Most send passes in one run of [outboxWork]. */
private const val MAX_PASSES = 3

/**
 * One background outbox run (#1829): sends every account with queued mail, then reads the accounts again and
 * sends those queued meanwhile (whose own request KEEP may have dropped), an account already sent this run
 * included, for at most [MAX_PASSES] passes. An account whose send left mail (waiting out its retry delay) or
 * threw isn't sent again in this run. `success()` only when every send left nothing and the outbox reads empty;
 * otherwise `retry()`, as when the accounts can't be read. "Left" is a flag, never a sum that could wrap.
 */
internal suspend fun outboxWork(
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

