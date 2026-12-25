package app.mailcrane.work

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.Data
import androidx.work.ExistingWorkPolicy
import androidx.work.ListenableWorker
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.Operation
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import androidx.work.await
import app.mailcrane.MainActivity
import app.mailcrane.R
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.SnoozeFailure
import app.mailcrane.core.WokenMessage
import app.mailcrane.notify.ContentPosts
import app.mailcrane.notify.MailNotifier
import app.mailcrane.notify.notificationGate
import app.mailcrane.settings.AppSettings
import app.mailcrane.widget.EXTRA_ACCOUNT_ID
import dagger.hilt.EntryPoint
import dagger.hilt.InstallIn
import dagger.hilt.android.EntryPointAccessors
import dagger.hilt.android.qualifiers.ApplicationContext
import dagger.hilt.components.SingletonComponent
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.isActive
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import java.util.concurrent.Future
import java.util.concurrent.TimeUnit
import javax.inject.Inject
import javax.inject.Singleton

/**
 * Keeps [SnoozeWorker] scheduled for the next snooze wake time (#1426): called after every snooze and
 * unsnooze, so the message comes back at its time with the app closed, not only once it is opened.
 */
fun interface SnoozeWakeSchedule {
    /** Schedules the background wake for the next wake time, or cancels it when nothing is snoozed. */
    suspend fun reschedule()
}

/**
 * Brings snoozed messages back (M4-06) while the app runs: [MainActivity] calls [wake] when it opens
 * and every minute while it's shown. [SnoozeWorker] does the same at the next wake time when the app
 * is in the background or closed; [reschedule] keeps it scheduled (#1426).
 */
@Singleton
class SnoozeWaker internal constructor(
    private val core: MailboxCore,
    private val notify: suspend (List<WokenMessage>) -> List<Long>,
    private val schedule: suspend (Long?) -> Unit,
    private val gate: WakeScheduleGate = wakeScheduleGate,
) : SnoozeWakeSchedule {
    @Inject
    constructor(
        @ApplicationContext context: Context,
        core: MailboxCore,
        settings: AppSettings,
    ) : this(
        core,
        gatedSnoozeNotices(context, settings),
        { scheduleAndAwait(context, it) },
    )

    /** Wakes what's due, notifies, and schedules the background job for the next wake time. */
    suspend fun wake() {
        try {
            wakeNotifyAndAck(core::wakeDueSnoozes, notify, core::ackWokenSnoozes)
            scheduleNext()
        } catch (_: SnoozeFailure) {
            // The database failed; the next tick tries again.
        }
    }

    /**
     * Schedules [SnoozeWorker] for the next wake time without waking anything (#1426): after a snooze or
     * unsnooze, when the app starts or leaves the screen, and when the clock or time zone changes.
     */
    override suspend fun reschedule() {
        try {
            scheduleNext()
        } catch (_: SnoozeFailure) {
            // The database failed: the schedule stays as it was, and the next wake or snooze sets it again.
        }
    }

    /**
     * Schedules the next wake through [gate] (#1874 review): never while [SnoozeWorker] wakes, which would cancel
     * it part-way (#1426 review); it reads the next wake time as it ends, after this caller's snooze.
     * @throws SnoozeFailure
     */
    private suspend fun scheduleNext() = gate.unlessWaking { schedule(core.nextSnoozeWake()) }
}

/**
 * Schedules [SnoozeWorker] from outside the job and waits, under the gate, until WorkManager has applied it: once
 * it returns, a job it replaced is stopped (see [WakeScheduleGate]).
 */
private suspend fun scheduleAndAwait(
    context: Context,
    wakeAt: Long?,
) {
    try {
        SnoozeWorker.scheduleAt(context, wakeAt).await()
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        // WorkManager couldn't apply it: the schedule stays as it was, and the next wake or snooze sets it again.
    }
}

/**
 * Orders every schedule of [SnoozeWorker] in this process (#1874 review). Each read of the next wake time runs
 * under one lock with the schedule it leads to, so an older read's schedule never lands after a newer one's
 * (WorkManager applies unique-work requests in the order they are made). While a background wake runs, from
 * [startWaking] to its own schedule in [endWaking], the foreground wake and [SnoozeWaker.reschedule] leave the
 * schedule to it: a replace would cancel it part-way (between its notices and their ack, or mid-replay), and its
 * own read, under the lock, comes after any snooze whose schedule was skipped.
 *
 * A schedule from outside waits, under the lock, until WorkManager has applied it, which stops a job it replaced.
 * A job that WorkManager had started but that hadn't reached [startWaking] yet finds itself stopped there and
 * wakes nothing; the request that replaced it wakes instead.
 */
internal class WakeScheduleGate {
    private val lock = Mutex()

    /** The background wake that runs, if any. Read and written under [lock] only. */
    private var owner: Any? = null

    /** A schedule was left to [owner]. Read and written under [lock] only. */
    private var skipped = false

    /** Runs [block] (a read and a schedule) under the lock, unless a background wake runs. */
    suspend fun unlessWaking(block: suspend () -> Unit) =
        lock.withLock {
            if (owner == null) block() else skipped = true
        }

    /**
     * A background wake starts: returns its token, or null when its job was cancelled or stopped already ([stopped];
     * a schedule replaced it before it got here). It must not wake then.
     */
    suspend fun startWaking(stopped: () -> Boolean): Any? =
        lock.withLock {
            if (!currentCoroutineContext().isActive || stopped()) return@withLock null
            Any().also {
                owner = it
                skipped = false
            }
        }

    /** The wake [token]'s own schedule, [block], under the lock; the wake has ended once it returns or throws. */
    suspend fun endWaking(
        token: Any,
        block: suspend () -> Unit,
    ) = lock.withLock {
        try {
            block()
        } finally {
            if (owner === token) {
                owner = null
                skipped = false
            }
        }
    }

    /**
     * The wake [token] ended without its schedule (it failed or was stopped); a no-op once [endWaking] ran. If a
     * schedule was left to it meanwhile, [reschedule] runs it now, so that snooze isn't held until a retry. Never
     * cancelled itself.
     */
    suspend fun abandonWaking(
        token: Any,
        reschedule: suspend () -> Unit,
    ) = withContext(NonCancellable) {
        lock.withLock {
            if (owner !== token) return@withLock
            owner = null
            if (skipped) {
                skipped = false
                reschedule()
            }
        }
    }
}

/** The process's one [WakeScheduleGate]: [SnoozeWaker] and [SnoozeWorker] share it. */
internal val wakeScheduleGate = WakeScheduleGate()

/**
 * Posts "Back from snooze" notices as the user's settings allow when each wake posts them (#1421):
 * nothing while the in-app notifications switch is off, and no sender or subject while hide-content or
 * the app lock is on. The settings are read on every call, so a change applies to the next wake.
 *
 * Posted with content, the gate is read again afterwards (#2581): hiding turned on between the first
 * read and the post may have been swept by [app.mailcrane.notify.NewMailChecker] before this notice was
 * there, which does not hold [noticeLock], so this takes away what it just showed itself. That read
 * follows [AppSettings.readContentHidden]: a settings file unreadable by then takes nothing away.
 */
internal fun gatedSnoozeNotices(
    context: Context,
    settings: AppSettings,
): suspend (List<WokenMessage>) -> List<Long> =
    { woken ->
        val gate = settings.notificationGate()
        val handled = SnoozeNotifier.notify(context, woken, gate.enabled, gate.hideContent)
        if (gate.enabled && !gate.hideContent) {
            // Not cancellable: a stop here would skip notifyAndAck's ack, and the notice would alert again
            // (#2633 review).
            withContext(NonCancellable) {
                // What the file says, not the unread default (#2716 review): one failed read here would
                // otherwise take away this notice and every one shown before it, all acked.
                if (settings.readContentHidden.first() == true) SnoozeNotifier.withdrawShownContent(context)
            }
        }
        handled
    }

/**
 * One wake, notify and ack at a time in this process: the foreground [SnoozeWaker] and
 * [SnoozeWorker] would otherwise both get the same unacknowledged notices and post them twice.
 */
private val noticeLock = Mutex()

/** Wakes with [wake], then [notifyAndAck], under [noticeLock]. Returns the woken notices. */
internal suspend fun wakeNotifyAndAck(
    wake: suspend () -> List<WokenMessage>,
    notify: suspend (List<WokenMessage>) -> List<Long>,
    ack: suspend (List<Long>) -> Unit,
): List<WokenMessage> =
    noticeLock.withLock {
        val woken = wake()
        notifyAndAck(woken, notify, ack)
        woken
    }

/**
 * Posts [woken] with [notify], then acknowledges with [ack] the notice ids [notify] returned: the
 * ones it posted or deliberately skipped (#1350, #1368). The rest come back on the next wake, and
 * nothing is acknowledged when that list is empty. Cancelled before the ack, nothing is
 * acknowledged; only the short ack is non-cancellable.
 */
internal suspend fun notifyAndAck(
    woken: List<WokenMessage>,
    notify: suspend (List<WokenMessage>) -> List<Long>,
    ack: suspend (List<Long>) -> Unit,
) {
    if (woken.isEmpty()) return
    val handled = notify(woken)
    if (handled.isEmpty()) return
    withContext(NonCancellable) {
        try {
            ack(handled)
        } catch (_: SnoozeFailure) {
            // The database failed; they come back on a later wake, at most twice more.
        }
    }
}

/**
 * [SnoozeWorker]'s work: wakes with [wake], notifies and acknowledges, then replays each woken
 * account with [replay]. Returns how many actions are left to retry, at most [UInt.MAX_VALUE]: the sum
 * saturates, so it never wraps round to 0 and skips the replay job (#1809 review). @throws SnoozeFailure
 */
internal suspend fun wakeInBackground(
    wake: suspend () -> List<WokenMessage>,
    notify: suspend (List<WokenMessage>) -> List<Long>,
    ack: suspend (List<Long>) -> Unit,
    replay: suspend (Long) -> UInt,
): UInt {
    val woken = wakeNotifyAndAck(wake, notify, ack)
    var left = 0u
    for (account in woken.map { it.accountId }.distinct()) {
        val more = replay(account)
        left = if (more > UInt.MAX_VALUE - left) UInt.MAX_VALUE else left + more
    }
    return left
}

/**
 * [SnoozeWorker]'s work on [core], the app's own, so the wake's and the moves' events reach the lists
 * the app shows (#1387): wakes, notifies with [notify] and acknowledges, replays each woken account,
 * then [schedule]s the next wake. With actions left (offline: the messages are already back on this
 * device; the server move is tried later) it first starts [replayLater], [SnoozeReplayWorker], and
 * ends: [schedule] replaces or cancels this very job, and WorkManager drops a cancelled worker's
 * retry (#1470). Retries itself only when the database failed, before anything was scheduled.
 *
 * Runs inside [gate]'s waking window (#1874 review), so no other schedule cancels it part-way and its final
 * read of the next wake time sees every snooze made meanwhile. A job cancelled or [stopped] before it starts
 * waking ends at once: the request that replaced it wakes instead.
 *
 * A next wake time that was already due when the wake started is one the wake couldn't take, so it never
 * schedules itself at once: it checks again [SNOOZE_STUCK_RECHECK_SECS] after [now] (#1874 QA, where it ran
 * about 25 times a second at full CPU). The core no longer reports a time it won't wake; this keeps any future
 * gap from looping. (Its returned notices can't tell: they include earlier, unacknowledged ones.)
 */
internal suspend fun snoozeWork(
    core: MailboxCore,
    notify: suspend (List<WokenMessage>) -> List<Long>,
    schedule: (Long?) -> Unit,
    gate: WakeScheduleGate = wakeScheduleGate,
    stopped: () -> Boolean = { false },
    now: () -> Long = { System.currentTimeMillis() / 1_000 },
    replayLater: () -> Unit,
): ListenableWorker.Result {
    val token = gate.startWaking(stopped) ?: return ListenableWorker.Result.success()
    return try {
        val startedAt = now()
        val left =
            wakeInBackground(
                // Replayed below, once, then by SnoozeReplayWorker (not the app's own loop too).
                wake = core::wakeDueSnoozesWithoutReplay,
                notify = notify,
                ack = core::ackWokenSnoozes,
                replay = core::replayActionsNow,
            )
        gate.endWaking(token) {
            // Before the schedule: it may cancel this job, and the code after it with it.
            if (left > 0u) replayLater()
            val next = core.nextSnoozeWake()
            // The wake took everything due when it started, so a time that was due then is one it can't take.
            val stuck = next != null && next <= startedAt
            schedule(if (stuck) startedAt + SNOOZE_STUCK_RECHECK_SECS else next)
        }
        ListenableWorker.Result.success()
    } catch (_: SnoozeFailure) {
        ListenableWorker.Result.retry()
    } finally {
        gate.abandonWaking(token) {
            try {
                schedule(core.nextSnoozeWake())
            } catch (_: SnoozeFailure) {
                // The database failed: this job's retry, or the next wake or snooze, sets it.
            }
        }
    }
}

/**
 * How long [snoozeWork] waits before it checks again when the next wake time was due before the wake started
 * (#1874 QA); the core's own recheck for a snooze it can't wake yet is the same 15 minutes.
 */
internal const val SNOOZE_STUCK_RECHECK_SECS = 15L * 60

/** How many passes over the account list one [snoozeReplayWork] run makes at most. */
internal const val SNOOZE_REPLAY_PASSES = 3

/**
 * How many runs [SnoozeReplayWorker] makes before it stops retrying (#1470 review): with its 30 s
 * exponential back-off (30 s, 1, 2, 4, 8, 16 and 32 minutes between them), about an hour of runs while
 * the network is up. WorkManager counts every start, so runs stopped part-way (the network lost
 * mid-run) count too, and a network that keeps dropping uses them up sooner. Each request counts its
 * own runs: a wake that asks for the job while one waits or runs appends a fresh request, which
 * starts at 0 (#1809 review). An account that can't sync
 * for good (signed out, say) would otherwise keep it retrying for ever; the next sync or snooze wake
 * replays what is left.
 */
internal const val SNOOZE_REPLAY_ATTEMPTS = 8

/**
 * [SnoozeReplayWorker]'s work (#1470): replays every account of [core] with work left for the server,
 * not only the ones a wake returned (a retry's wake returns none: they were acknowledged). Retries
 * while actions are left or the database failed, until run [attempt] (from 0) is the last of
 * [SNOOZE_REPLAY_ATTEMPTS]. Never schedules a wake, so nothing cancels it from inside.
 *
 * Reads the account list again after each pass and replays the accounts that joined it. If accounts
 * are still unreplayed after the last pass, the run retries rather than succeeding with a move back
 * left (#1809 review); a wake during this run also appends a request of its own (see
 * [SnoozeReplayWorker.enqueue]).
 *
 * [mine] is this request's generation and [latest] the newest one enqueued (#1830). When a newer
 * request is queued behind this one, it replays everything once this one ends, so this run ends at
 * once with a success and calls nothing on [core]. Checked at the start of every run, a retry's too, so
 * an older request backing off ends at its next run once a newer one is appended, and again before a
 * retry, so one appended during a run starts once that run ends rather than after its back-off: however
 * many wakes enqueued while offline, only the newest request replays. [latest] is a plain preferences read and never
 * waits on WorkManager (a blocking query in the worker hung the test, #1830). The accounts it retries
 * on are only those whose replay can do something now (#1828): signed-out accounts and work a JMAP
 * replay has no step for don't keep it retrying.
 */
internal suspend fun snoozeReplayWork(
    core: MailboxCore,
    attempt: Int = 0,
    mine: Long = 0,
    latest: () -> Long = { mine },
): ListenableWorker.Result {
    if (mine < latest()) return ListenableWorker.Result.success()
    val done =
        try {
            // A Boolean, not a sum: adding the counts could wrap a UInt round to 0 (#1809 review).
            var anyLeft = false
            val replayed = mutableSetOf<Long>()
            var passes = 0
            var fresh = core.accountsWithServerWork()
            while (fresh.isNotEmpty() && passes < SNOOZE_REPLAY_PASSES) {
                for (account in fresh) {
                    if (core.replayActionsNow(account) > 0u) anyLeft = true
                    replayed += account
                }
                passes++
                fresh = core.accountsWithServerWork().filterNot { it in replayed }
            }
            // Accounts that joined during the last pass weren't replayed: not done.
            !anyLeft && fresh.isEmpty()
        } catch (_: SnoozeFailure) {
            false
        }
    // A newer request appended during this run replays what is left: ending here lets it start now
    // instead of waiting out this request's back-off (#1921 review).
    return if (done || attempt + 1 >= SNOOZE_REPLAY_ATTEMPTS || mine < latest()) {
        ListenableWorker.Result.success()
    } else {
        ListenableWorker.Result.retry()
    }
}

/** Wakes due snoozes in the background and moves the messages back on the server. */
class SnoozeWorker(
    context: Context,
    params: WorkerParameters,
) : CoroutineWorker(context, params) {
    @EntryPoint
    @InstallIn(SingletonComponent::class)
    interface Deps {
        fun mailbox(): MailboxCore

        fun settings(): AppSettings
    }

    override suspend fun doWork(): Result =
        withContext(Dispatchers.IO) {
            val deps = EntryPointAccessors.fromApplication(applicationContext, Deps::class.java)
            snoozeWork(
                deps.mailbox(),
                gatedSnoozeNotices(applicationContext, deps.settings()),
                { scheduleAt(applicationContext, it) },
                stopped = { isStopped },
                replayLater = { SnoozeReplayWorker.enqueue(applicationContext) },
            )
        }

    companion object {
        private const val NAME = "snooze-wake"

        /**
         * Runs the job at [wakeAt] (Unix seconds), replacing an earlier schedule; null cancels it. Not an
         * exact alarm (that needs a special permission): Android may run it a little late. From outside the job,
         * only through [WakeScheduleGate], awaiting the operation it returns.
         */
        fun scheduleAt(
            context: Context,
            wakeAt: Long?,
        ): Operation {
            val work = WorkManager.getInstance(context)
            if (wakeAt == null) return work.cancelUniqueWork(NAME)
            val delayMs = (wakeAt * 1_000 - System.currentTimeMillis()).coerceAtLeast(0)
            val request =
                OneTimeWorkRequestBuilder<SnoozeWorker>()
                    .setInitialDelay(delayMs, TimeUnit.MILLISECONDS)
                    .build()
            return work.enqueueUniqueWork(NAME, ExistingWorkPolicy.REPLACE, request)
        }
    }
}

/**
 * Moves woken messages back on the server once [SnoozeWorker] couldn't (#1470), with WorkManager's
 * back-off while actions are left. Under a name of its own, so the next wake's schedule never cancels
 * it.
 */
class SnoozeReplayWorker(
    context: Context,
    params: WorkerParameters,
) : CoroutineWorker(context, params) {
    override suspend fun doWork(): Result =
        withContext(Dispatchers.IO) {
            val deps = EntryPointAccessors.fromApplication(applicationContext, SnoozeWorker.Deps::class.java)
            snoozeReplayWork(deps.mailbox(), runAttemptCount, requestGeneration(inputData)) {
                latestGeneration(applicationContext)
            }
        }

    companion object {
        private const val NAME = "snooze-replay"

        /** The input key of a request's generation (#1830). */
        internal const val KEY_GENERATION = "generation"

        /** The preferences file of the generation counter: about WorkManager requests, not mail. */
        private const val PREFS = "snooze_replay"

        /** Held while a generation is taken and its request enqueued, so the chain's order is theirs. */
        private val generationLock = Any()

        /** The last generation given out, its request stored or not yet (#1830 review). */
        private const val KEY_GIVEN = "given"

        /**
         * Runs the job once the network is up. A request already waiting or running is kept, so its
         * back-off carries on, and this one is appended after it (#1809 review): KEEP would drop it, so
         * a wake whose move back failed after the running job's last read was never replayed, and its
         * account inherited the waiting request's spent attempts. The appended request replays every
         * account with work left, with [SNOOZE_REPLAY_ATTEMPTS] runs of its own; with nothing left it
         * ends at once.
         *
         * Each request carries the next generation of a counter in preferences (#1830), so the ones
         * queued before it end without replaying (see [snoozeReplayWork]): offline, N wakes no longer
         * cost N times [SNOOZE_REPLAY_ATTEMPTS] runs. Generations are given out and requests enqueued
         * under one lock, so two racing calls get distinct generations in their chain order. The counter
         * is saved only once WorkManager has stored the request: a request lost to a failed enqueue or a
         * process death never makes the older ones end with nothing replaying.
         */
        fun enqueue(context: Context) {
            synchronized(generationLock) {
                val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
                val current = maxOf(prefs.getLong(KEY_GENERATION, 0), prefs.getLong(KEY_GIVEN, 0))
                val generation = nextGeneration(current)
                prefs.edit().putLong(KEY_GIVEN, generation).commit()
                val request =
                    OneTimeWorkRequestBuilder<SnoozeReplayWorker>()
                        .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
                        .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 30, TimeUnit.SECONDS)
                        .setInputData(Data.Builder().putLong(KEY_GENERATION, generation).build())
                        .build()
                val stored =
                    WorkManager
                        .getInstance(context)
                        .enqueueUniqueWork(NAME, ExistingWorkPolicy.APPEND_OR_REPLACE, request)
                        .result
                // Runs once the operation is done, never waiting on it (#1830).
                stored.addListener({ saveGeneration(prefs, generation, stored) }, Runnable::run)
            }
        }

        /** Saves [generation] as the newest, once [stored] succeeded, unless a newer one is saved already. */
        private fun saveGeneration(
            prefs: SharedPreferences,
            generation: Long,
            stored: Future<*>,
        ) {
            try {
                stored.get()
            } catch (_: Exception) {
                // Not stored: the older requests keep running as the newest.
                return
            }
            synchronized(generationLock) {
                val saved = prefs.getLong(KEY_GENERATION, 0)
                if (supersedes(generation, saved)) {
                    prefs.edit().putLong(KEY_GENERATION, generation).commit()
                }
            }
        }

        /** The newest generation [enqueue] gave out; 0 when none was, or app data was cleared. */
        internal fun latestGeneration(context: Context): Long =
            context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getLong(KEY_GENERATION, 0)

        /**
         * The generation after [current]. Saturates at [Long.MAX_VALUE], never reached in practice,
         * rather than wrapping: a wrapped one would sort below the saved one (#1921 review).
         */
        internal fun nextGeneration(current: Long): Long = if (current == Long.MAX_VALUE) current else current + 1

        /** Whether [generation] is newer than the [saved] one, so saving it never moves backwards. */
        internal fun supersedes(
            generation: Long,
            saved: Long,
        ): Boolean = saved < generation

        /**
         * The generation of a request with [input]. One enqueued by an older build has none and counts
         * as current: it runs as before.
         */
        internal fun requestGeneration(input: Data): Long =
            if (input.keyValueMap[KEY_GENERATION] is Long) input.getLong(KEY_GENERATION, 0) else Long.MAX_VALUE
    }
}

/**
 * Posts "Back from snooze" notifications, when the user allowed notifications, in the app (#1421) and
 * in the system. With hideContent they say "New message" under their title, like new mail does.
 */
object SnoozeNotifier {
    private const val CHANNEL = "snoozed"

    /** The tag every snooze notice is posted with, so its ids never meet [app.mailcrane.notify.MailNotifier]'s. */
    internal const val TAG = "app.mailcrane.snooze"

    /** The notification id of notice [noticeId]: its own, never negative (#1368). */
    internal fun notificationId(noticeId: Long): Int = (noticeId and 0x3fffffff).toInt()

    /**
     * Posts [woken] and returns the notice ids it handled, to acknowledge: all of them when
     * notifications aren't allowed, by the app's switch ([enabled]) or the system (deliberately
     * skipped), else the ones posted before a revoked permission stopped it (#1368). With
     * [hideContent], no sender or subject is shown (#1421).
     */
    fun notify(
        context: Context,
        woken: List<WokenMessage>,
        enabled: Boolean = true,
        hideContent: Boolean = false,
    ): List<Long> {
        if (woken.isEmpty() || !enabled || !allowed(context)) return woken.map { it.noticeId }
        val manager = NotificationManagerCompat.from(context)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel =
                NotificationChannel(
                    CHANNEL,
                    context.getString(R.string.snooze_channel_name),
                    NotificationManager.IMPORTANCE_DEFAULT,
                ).apply { description = context.getString(R.string.snooze_channel_description) }
            context.getSystemService(NotificationManager::class.java)?.createNotificationChannel(channel)
        }
        val open =
            PendingIntent.getActivity(
                context,
                0,
                Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
        val posted = mutableListOf<Long>()
        for (message in woken) {
            val text =
                if (hideContent) {
                    context.getString(R.string.notify_new_message)
                } else {
                    val subject = message.subject.ifBlank { context.getString(R.string.snooze_woken_no_subject) }
                    if (message.from.isBlank()) subject else "${message.from}: $subject"
                }
            val notification =
                NotificationCompat
                    .Builder(context, CHANNEL)
                    .setSmallIcon(R.drawable.ic_mc_snooze)
                    .setContentTitle(context.getString(R.string.snooze_woken_title))
                    .setContentText(text)
                    .setContentIntent(open)
                    .setAutoCancel(true)
                    // Message text stays off the lock screen.
                    .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
                    // Its account, so removing the account takes the notice away too (#1324).
                    .addExtras(
                        Bundle().apply {
                            putLong(EXTRA_ACCOUNT_ID, message.accountId)
                            putBoolean(MailNotifier.EXTRA_CONTENT_HIDDEN, hideContent)
                        },
                    ).build()
            val id = notificationId(message.noticeId)
            // Kept across a restart too (#2635): what this process remembers dies with it. Before the post, so
            // it never shows content unlisted (#2635 review).
            if (!hideContent) ContentPosts.add(context, ContentPosts.Kind.SNOOZE, listOf(id))
            try {
                manager.notify(TAG, id, notification)
            } catch (_: SecurityException) {
                return posted
            }
            synchronized(postedWithContent) {
                if (hideContent) postedWithContent.remove(id) else postedWithContent.add(id)
            }
            // Once more after the post (#2635 review): a sweep from [MailNotifier], which doesn't hold noticeLock,
            // may have read and dropped the entry while the post was not there yet. The newer time keeps it from
            // a sweep that read the first one.
            if (hideContent) {
                ContentPosts.remove(context, ContentPosts.Kind.SNOOZE, listOf(id), durable = true)
            } else {
                ContentPosts.add(context, ContentPosts.Kind.SNOOZE, listOf(id))
            }
            posted += message.noticeId
        }
        return posted
    }

    /**
     * Cancels the notices of every account not in [liveAccountIds] (#1324). A notice posted by an
     * older build names no account and is left alone: it opens only the app. Never throws.
     */
    fun withdrawAccountsExcept(
        context: Context,
        liveAccountIds: Set<Long>,
    ) {
        val system = context.getSystemService(NotificationManager::class.java) ?: return
        val active =
            try {
                system.activeNotifications.orEmpty()
            } catch (_: RuntimeException) {
                return
            }
        val withdrawn = mutableListOf<Int>()
        for (sbn in active) {
            if (sbn.tag != TAG) continue
            val extras = sbn.notification.extras ?: continue
            if (!extras.containsKey(EXTRA_ACCOUNT_ID)) continue
            if (extras.getLong(EXTRA_ACCOUNT_ID) in liveAccountIds) continue
            try {
                system.cancel(TAG, sbn.id)
                withdrawn += sbn.id
            } catch (_: RuntimeException) {
                // The system refused: the next start tries again, and nothing to log.
            }
        }
        // Gone, so its entry no longer takes one of the list's places (#2635 review).
        ContentPosts.remove(context, ContentPosts.Kind.SNOOZE, withdrawn)
    }

    /**
     * The ids of the notices this process posted with content and has not withdrawn (#2633 review): a notice
     * just posted may not be listed by the system yet, nor one the user snoozed in the shade. Lost with the
     * process; guarded by itself.
     */
    private val postedWithContent = HashSet<Int>()

    /** Forgets [postedWithContent], for tests: it outlives a test in its sandbox. */
    internal fun forgetPostsForTest() = synchronized(postedWithContent) { postedWithContent.clear() }

    /** [postedWithContent], for tests. */
    internal fun idsPostedWithContent(): Set<Int> = synchronized(postedWithContent) { postedWithContent.toSet() }

    /**
     * Cancels each notice not posted with hideContent, one from a build before this one included (#2581):
     * it may show a sender and Subject. Those the system lists, and those this process posted with content,
     * by id: a cancel after a notify applies in order, though the post is not listed yet. Those a process
     * before this one posted with content too, from [ContentPosts] (#2635). Never throws.
     */
    fun withdrawShownContent(context: Context) {
        val system = context.getSystemService(NotificationManager::class.java) ?: return
        val active =
            try {
                system.activeNotifications.orEmpty()
            } catch (_: RuntimeException) {
                emptyArray()
            }
        val ids = synchronized(postedWithContent) { postedWithContent.toMutableSet() }
        val listedHidden = mutableSetOf<Int>()
        for (sbn in active) {
            if (sbn.tag != TAG) continue
            if (sbn.notification.extras?.getBoolean(MailNotifier.EXTRA_CONTENT_HIDDEN, false) == true) {
                listedHidden += sbn.id
                continue
            }
            ids += sbn.id
        }
        // Those posted with content by a process before this one, snoozed in the shade since (#2635); one the
        // system lists as posted hidden since is left.
        val kept = ContentPosts.entries(context, ContentPosts.Kind.SNOOZE) - listedHidden
        ids += kept.keys
        val cancelled = mutableListOf<Int>()
        for (id in ids) {
            try {
                system.cancel(TAG, id)
                synchronized(postedWithContent) { postedWithContent.remove(id) }
                cancelled += id
            } catch (_: RuntimeException) {
                // The system refused this one: the rest are still taken away, and nothing to log.
            }
        }
        // Only as read: a notice posted again meanwhile, its entry newer, keeps it (#2635 review).
        ContentPosts.removeIfUnchanged(context, ContentPosts.Kind.SNOOZE, kept.filterKeys { it in cancelled })
    }

    private fun allowed(context: Context): Boolean =
        NotificationManagerCompat.from(context).areNotificationsEnabled() &&
            (
                Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
                    ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) ==
                    PackageManager.PERMISSION_GRANTED
            )
}
