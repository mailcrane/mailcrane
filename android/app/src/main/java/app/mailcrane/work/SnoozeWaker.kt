package app.mailcrane.work

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.ListenableWorker
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import app.mailcrane.MainActivity
import app.mailcrane.R
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.SnoozeFailure
import app.mailcrane.core.WokenMessage
import app.mailcrane.notify.notificationGate
import app.mailcrane.settings.AppSettings
import app.mailcrane.widget.EXTRA_ACCOUNT_ID
import dagger.hilt.EntryPoint
import dagger.hilt.InstallIn
import dagger.hilt.android.EntryPointAccessors
import dagger.hilt.android.qualifiers.ApplicationContext
import dagger.hilt.components.SingletonComponent
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.isActive
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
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
    private val schedule: (Long?) -> Unit,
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
        { SnoozeWorker.scheduleAt(context, it, spareDue = true) },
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
 * Orders every schedule of [SnoozeWorker] in this process (#1874 review). Each read of the next wake time runs
 * under one lock with the schedule it leads to, so an older read's schedule never lands after a newer one's
 * (WorkManager applies unique-work requests in the order they are made). While a background wake runs, from
 * [startWaking] to its own schedule in [endWaking], the foreground wake and [SnoozeWaker.reschedule] leave the
 * schedule to it: a replace would cancel it part-way (between its notices and their ack, or mid-replay), and its
 * own read, under the lock, comes after any snooze whose schedule was skipped.
 */
internal class WakeScheduleGate {
    private val lock = Mutex()

    /** A background wake runs. Read and written under [lock] only. */
    private var waking = false

    /** Runs [block] (a read and a schedule) under the lock, unless a background wake runs. */
    suspend fun unlessWaking(block: suspend () -> Unit) =
        lock.withLock {
            if (!waking) block()
        }

    /**
     * A background wake starts. False when its job was cancelled already (a schedule replaced it before it got
     * here): it must not wake then, as the request that replaced it does.
     */
    suspend fun startWaking(): Boolean =
        lock.withLock {
            if (!currentCoroutineContext().isActive) return@withLock false
            waking = true
            true
        }

    /** The background wake's own schedule, [block], under the lock; the wake has ended once it returns or throws. */
    suspend fun endWaking(block: suspend () -> Unit) =
        lock.withLock {
            try {
                block()
            } finally {
                waking = false
            }
        }

    /** The background wake ended without its schedule (it failed or was cancelled). Never cancelled itself. */
    suspend fun abandonWaking() =
        withContext(NonCancellable) {
            lock.withLock { waking = false }
        }
}

/** The process's one [WakeScheduleGate]: [SnoozeWaker] and [SnoozeWorker] share it. */
internal val wakeScheduleGate = WakeScheduleGate()

/**
 * Posts "Back from snooze" notices as the user's settings allow when each wake posts them (#1421):
 * nothing while the in-app notifications switch is off, and no sender or subject while hide-content or
 * the app lock is on. The settings are read on every call, so a change applies to the next wake.
 */
internal fun gatedSnoozeNotices(
    context: Context,
    settings: AppSettings,
): suspend (List<WokenMessage>) -> List<Long> =
    { woken ->
        val gate = settings.notificationGate()
        SnoozeNotifier.notify(context, woken, gate.enabled, gate.hideContent)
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
 * read of the next wake time sees every snooze made meanwhile. A job cancelled before it starts waking ends
 * at once: the request that replaced it wakes instead.
 */
internal suspend fun snoozeWork(
    core: MailboxCore,
    notify: suspend (List<WokenMessage>) -> List<Long>,
    schedule: (Long?) -> Unit,
    gate: WakeScheduleGate = wakeScheduleGate,
    replayLater: () -> Unit,
): ListenableWorker.Result {
    if (!gate.startWaking()) return ListenableWorker.Result.success()
    return try {
        val left =
            wakeInBackground(
                // Replayed below, once, then by SnoozeReplayWorker (not the app's own loop too).
                wake = core::wakeDueSnoozesWithoutReplay,
                notify = notify,
                ack = core::ackWokenSnoozes,
                replay = core::replayActionsNow,
            )
        gate.endWaking {
            // Before the schedule: it may cancel this job, and the code after it with it.
            if (left > 0u) replayLater()
            schedule(core.nextSnoozeWake())
        }
        ListenableWorker.Result.success()
    } catch (_: SnoozeFailure) {
        ListenableWorker.Result.retry()
    } finally {
        gate.abandonWaking()
    }
}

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
 */
internal suspend fun snoozeReplayWork(
    core: MailboxCore,
    attempt: Int = 0,
): ListenableWorker.Result {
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
    return if (done || attempt + 1 >= SNOOZE_REPLAY_ATTEMPTS) {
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
                replayLater = { SnoozeReplayWorker.enqueue(applicationContext) },
            )
        }

    companion object {
        private const val NAME = "snooze-wake"

        /**
         * Runs the job at [wakeAt] (Unix seconds), replacing an earlier schedule; null cancels it. Not an
         * exact alarm (that needs a special permission): Android may run it a little late.
         *
         * With [spareDue], a [wakeAt] already due keeps a job that waits or runs (#1874 review): that job is due
         * too, or starting (WorkManager may have started the app for it, and the app's start reschedules), and
         * replacing it could cancel it part-way. The job's own schedule always replaces: it runs under this name.
         */
        fun scheduleAt(
            context: Context,
            wakeAt: Long?,
            spareDue: Boolean = false,
        ) {
            val work = WorkManager.getInstance(context)
            if (wakeAt == null) {
                work.cancelUniqueWork(NAME)
                return
            }
            val delayMs = (wakeAt * 1_000 - System.currentTimeMillis()).coerceAtLeast(0)
            val request =
                OneTimeWorkRequestBuilder<SnoozeWorker>()
                    .setInitialDelay(delayMs, TimeUnit.MILLISECONDS)
                    .build()
            val policy = if (spareDue && delayMs == 0L) ExistingWorkPolicy.KEEP else ExistingWorkPolicy.REPLACE
            work.enqueueUniqueWork(NAME, policy, request)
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
            snoozeReplayWork(deps.mailbox(), runAttemptCount)
        }

    companion object {
        private const val NAME = "snooze-replay"

        /**
         * Runs the job once the network is up. A request already waiting or running is kept, so its
         * back-off carries on, and this one is appended after it (#1809 review): KEEP would drop it, so
         * a wake whose move back failed after the running job's last read was never replayed, and its
         * account inherited the waiting request's spent attempts. The appended request replays every
         * account with work left, with [SNOOZE_REPLAY_ATTEMPTS] runs of its own; with nothing left it
         * ends at once.
         */
        fun enqueue(context: Context) {
            val request =
                OneTimeWorkRequestBuilder<SnoozeReplayWorker>()
                    .setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
                    .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 30, TimeUnit.SECONDS)
                    .build()
            WorkManager.getInstance(context).enqueueUniqueWork(NAME, ExistingWorkPolicy.APPEND_OR_REPLACE, request)
        }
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
                    .addExtras(Bundle().apply { putLong(EXTRA_ACCOUNT_ID, message.accountId) })
                    .build()
            try {
                manager.notify(TAG, notificationId(message.noticeId), notification)
            } catch (_: SecurityException) {
                return posted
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
        for (sbn in active) {
            if (sbn.tag != TAG) continue
            val extras = sbn.notification.extras ?: continue
            if (!extras.containsKey(EXTRA_ACCOUNT_ID)) continue
            if (extras.getLong(EXTRA_ACCOUNT_ID) in liveAccountIds) continue
            try {
                system.cancel(TAG, sbn.id)
            } catch (_: RuntimeException) {
                // The system refused: the next start tries again, and nothing to log.
            }
        }
    }

    private fun allowed(context: Context): Boolean =
        NotificationManagerCompat.from(context).areNotificationsEnabled() &&
            (
                Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
                    ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) ==
                    PackageManager.PERMISSION_GRANTED
            )
}
