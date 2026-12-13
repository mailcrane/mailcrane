package app.mailcrane.work

import androidx.work.ListenableWorker
import app.mailcrane.core.CoreEvent
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.MessageAction
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.ServerSearchResult
import app.mailcrane.core.SnoozeFailure
import app.mailcrane.core.WokenMessage
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test

private fun woken(notice: Long) = WokenMessage(1, 10 + notice, "Lunch", "Ana", notice)

/** Like the core (#1350): a notice comes back on every wake until it is acknowledged. */
internal class FakeSnoozes : MailboxCore {
    var pending = listOf(woken(5))
    val acks = mutableListOf<List<Long>>()

    /** Every call the worker makes, in order. */
    val calls = mutableListOf<String>()

    /** What [replayActionsNow] returns: actions left to retry. */
    var left = 0u

    /** When set, [wakeDueSnoozes] waits for it, so a test can cancel the caller mid-call. */
    var gate: CompletableDeferred<Unit>? = null

    override suspend fun wakeDueSnoozes(): List<WokenMessage> {
        gate?.await()
        calls += "wake"
        return pending
    }

    override suspend fun wakeDueSnoozesWithoutReplay(): List<WokenMessage> {
        calls += "wake without replay"
        return pending
    }

    override suspend fun ackWokenSnoozes(noticeIds: List<Long>) {
        calls += "ack $noticeIds"
        acks += noticeIds
        pending = pending.filterNot { it.noticeId in noticeIds }
    }

    /** What [replayActionsNow] returns for an account; [left] for each unless set. */
    var leftFor: (Long) -> UInt = { left }

    /** What [nextSnoozeWake] returns. */
    var next: Long? = 2_000

    /** What [accountsWithServerWork] returns. */
    var serverWork = listOf<Long>()

    /** When set, [accountsWithServerWork] throws it. */
    var serverWorkFailure: SnoozeFailure? = null

    override suspend fun replayActionsNow(accountId: Long): UInt {
        calls += "replay $accountId"
        return leftFor(accountId)
    }

    /** When set, [nextSnoozeWake] throws it. */
    var nextFailure: SnoozeFailure? = null

    override suspend fun nextSnoozeWake(): Long? {
        calls += "next"
        nextFailure?.let { throw it }
        return next
    }

    /** Runs after [accountsWithServerWork] has read its answer, with the read's number (from 1). */
    var afterRead: (Int) -> Unit = {}

    override suspend fun accountsWithServerWork(): List<Long> {
        calls += "accounts with server work"
        serverWorkFailure?.let { throw it }
        val read = serverWork
        afterRead(calls.count { it == "accounts with server work" })
        return read
    }

    override val events = MutableSharedFlow<CoreEvent>()

    override suspend fun listMessages(
        folderId: Long,
        offset: Int,
        limit: Int,
    ) = emptyList<MessageSummary>()

    override suspend fun syncFolder(folderId: Long) = Unit

    override suspend fun loadOlder(
        folderId: Long,
        count: Int,
    ) = 0

    override suspend fun refreshFolders(accountId: Long): Long? = null

    override suspend fun listFolders(accountId: Long) = emptyList<FolderSummary>()

    override suspend fun swipeAction(
        messageId: Long,
        action: MessageAction,
        undoable: Boolean,
    ) = Unit

    override suspend fun undoAction(messageId: Long) = false

    override suspend fun searchMessages(
        accountId: Long,
        folderId: Long?,
        query: String,
        limit: Int,
        offset: Int,
    ) = emptyList<MessageSummary>()

    override suspend fun searchServer(
        folderId: Long,
        query: String,
    ) = ServerSearchResult(false, 0u, emptyList())

    override suspend fun searchAllAccounts(
        query: String,
        limit: Int,
        offset: Int,
    ) = emptyList<MessageSummary>()
}

@OptIn(ExperimentalCoroutinesApi::class)
class SnoozeWakerTest {
    private val core = FakeSnoozes()
    private val posted = mutableListOf<List<Long>>()
    private val scheduled = mutableListOf<Long?>()
    private val waker = SnoozeWaker(core, ::post, { scheduled += it })

    private fun post(woken: List<WokenMessage>): List<Long> {
        val ids = woken.map { it.noticeId }
        posted += ids
        return ids
    }

    /** #1426: the background wake follows the next wake time, and is cancelled once nothing is snoozed. */
    @Test
    fun rescheduleSetsTheNextWakeTimeWithoutWakingAnything() =
        runTest {
            core.next = 1_800_000_000
            waker.reschedule()
            core.next = null
            waker.reschedule()
            assertEquals(listOf<Long?>(1_800_000_000, null), scheduled)
            assertEquals(listOf("next", "next"), core.calls)
            assertEquals(emptyList<List<Long>>(), posted)
        }

    /**
     * #1426 review, #1874 review: while a background wake runs, a snooze's reschedule is left to it (the foreground
     * wake's schedule goes through the same gate), so nothing cancels it part-way, and its own schedule as it ends has the new time.
     */
    @Test
    fun aRescheduleWhileTheBackgroundWakeRunsIsLeftToItAndItSchedulesTheNewTime() =
        runTest {
            val gate = WakeScheduleGate()
            val waking = CompletableDeferred<Unit>()
            val slowWake =
                object : MailboxCore by core {
                    override suspend fun wakeDueSnoozesWithoutReplay(): List<WokenMessage> {
                        waking.await()
                        return core.wakeDueSnoozesWithoutReplay()
                    }
                }
            val byWorker = mutableListOf<Long?>()
            val worker = launch { snoozeWork(slowWake, ::post, { byWorker += it }, gate, now = { 0 }) {} }
            runCurrent()
            core.next = 900
            val app = SnoozeWaker(core, ::post, { scheduled += it }, gate)
            app.reschedule()
            assertEquals(emptyList<Long?>(), scheduled)

            waking.complete(Unit)
            advanceUntilIdle()
            worker.join()
            assertEquals(listOf<Long?>(900), byWorker)
            // The wake has ended: the next reschedule schedules again.
            app.reschedule()
            assertEquals(listOf<Long?>(900), scheduled)
        }

    /**
     * #1874 review: a snooze made after the background wake read the next wake time, but before its schedule
     * landed, is scheduled after it, never overtaken by the older time.
     */
    @Test
    fun aSnoozeAfterTheWorkersLastReadIsScheduledAfterTheWorkersOwnSchedule() =
        runTest {
            val gate = WakeScheduleGate()
            val reading = CompletableDeferred<Unit>()
            var held = true
            val slowRead =
                object : MailboxCore by core {
                    override suspend fun nextSnoozeWake(): Long? {
                        val read = core.nextSnoozeWake()
                        if (held) reading.await()
                        return read
                    }
                }
            val order = mutableListOf<String>()
            val worker = launch { snoozeWork(slowRead, ::post, { order += "worker $it" }, gate, now = { 0 }) {} }
            runCurrent()
            // The worker has read 2000 and not scheduled yet. The user snoozes until 900.
            held = false
            core.next = 900
            val app = SnoozeWaker(core, ::post, { order += "app $it" }, gate)
            val reschedule = launch { app.reschedule() }
            runCurrent()
            reading.complete(Unit)
            advanceUntilIdle()
            worker.join()
            reschedule.join()
            assertEquals(listOf("worker 2000", "app 900"), order)
        }

    /** #1874 review: a background wake cancelled (replaced) before it starts waking wakes nothing. */
    @Test
    fun aWorkerCancelledBeforeItStartsWakesNothingAndLeavesTheGateOpen() =
        runTest {
            val gate = WakeScheduleGate()
            val reading = CompletableDeferred<Unit>()
            val slowRead =
                object : MailboxCore by core {
                    override suspend fun nextSnoozeWake(): Long? {
                        reading.await()
                        return core.nextSnoozeWake()
                    }
                }
            // A reschedule holds the gate while it reads; the worker waits for it, and is cancelled meanwhile.
            val reschedule = launch { SnoozeWaker(slowRead, ::post, { scheduled += it }, gate).reschedule() }
            runCurrent()
            val worker = launch { snoozeWork(core, ::post, { scheduled += it }, gate, now = { 0 }) {} }
            runCurrent()
            worker.cancel()
            reading.complete(Unit)
            advanceUntilIdle()
            reschedule.join()
            assertEquals(false, "wake without replay" in core.calls)
            assertEquals(emptyList<List<Long>>(), posted)
            SnoozeWaker(core, ::post, { scheduled += it }, gate).reschedule()
            assertEquals(listOf<Long?>(2_000, 2_000), scheduled)
        }

    /**
     * #1874 review: a background wake whose job WorkManager stopped before it got the gate (a schedule from outside
     * replaced it, and was applied, while it waited) wakes nothing.
     */
    @Test
    fun aWorkerStoppedBeforeItStartsWakesNothing() =
        runTest {
            val gate = WakeScheduleGate()
            val result = snoozeWork(core, ::post, { scheduled += it }, gate, stopped = { true }, now = { 0 }) {}
            assertEquals(ListenableWorker.Result.success(), result)
            assertEquals(emptyList<String>(), core.calls)
            SnoozeWaker(core, ::post, { scheduled += it }, gate).reschedule()
            assertEquals(listOf<Long?>(2_000), scheduled)
        }

    /** #1874 review: a reschedule left to a background wake that then fails runs as the wake ends. */
    @Test
    fun aRescheduleLeftToAWakeThatFailsRunsAsItEnds() =
        runTest {
            val gate = WakeScheduleGate()
            val waking = CompletableDeferred<Unit>()
            val failing =
                object : MailboxCore by core {
                    override suspend fun wakeDueSnoozesWithoutReplay(): List<WokenMessage> {
                        waking.await()
                        throw SnoozeFailure.Storage()
                    }
                }
            val byWorker = mutableListOf<Long?>()
            val worker = launch { snoozeWork(failing, ::post, { byWorker += it }, gate, now = { 0 }) {} }
            runCurrent()
            core.next = 900
            SnoozeWaker(core, ::post, { scheduled += it }, gate).reschedule()
            assertEquals(emptyList<Long?>(), scheduled)
            waking.complete(Unit)
            advanceUntilIdle()
            worker.join()
            assertEquals(listOf<Long?>(900), byWorker)
        }

    /** #1874 review: an ended wake's late abandon leaves the next wake's window alone. */
    @Test
    fun anEndedWakesAbandonLeavesTheNextWakeAlone() =
        runTest {
            val gate = WakeScheduleGate()
            val first = gate.startWaking { false }!!
            gate.endWaking(first) {}
            gate.startWaking { false }!!
            gate.abandonWaking(first) { scheduled += 1L }
            SnoozeWaker(core, ::post, { scheduled += it }, gate).reschedule()
            assertEquals(emptyList<Long?>(), scheduled)
        }

    @Test
    fun aRescheduleWhoseReadFailsLeavesTheScheduleAlone() =
        runTest {
            core.nextFailure = SnoozeFailure.NotFound()
            waker.reschedule()
            assertEquals(emptyList<Long?>(), scheduled)
        }

    @Test
    fun aWakeCancelledMidCallIsNotAcknowledgedAndTheNextWakePostsIt() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            core.gate = gate
            val job = launch { waker.wake() }
            runCurrent()
            job.cancel()
            gate.complete(Unit)
            advanceUntilIdle()
            assertEquals(emptyList<List<Long>>(), core.acks)
            assertEquals(emptyList<List<Long>>(), posted)

            core.gate = null
            waker.wake()
            assertEquals(listOf(listOf(5L)), posted)
            assertEquals(listOf(listOf(5L)), core.acks)
            assertEquals(listOf<Long?>(2_000), scheduled)
            // Acknowledged: not posted again.
            waker.wake()
            assertEquals(1, posted.size)
        }

    @Test
    fun aNoticeNotPostedBecauseNotificationsAreOffIsStillAcknowledged() =
        runTest {
            // SnoozeNotifier.notify returns every id, unposted, when notifications aren't allowed.
            val quiet = SnoozeWaker(core, { w -> w.map { it.noticeId } }, {})
            quiet.wake()
            assertEquals(listOf(listOf(5L)), core.acks)
        }

    @Test
    fun theWorkerAcknowledgesBeforeReplayingAndCountsWhatIsLeft() =
        runTest {
            val order = mutableListOf<String>()
            core.pending = listOf(woken(5), woken(6))
            val left =
                wakeInBackground(
                    wake = { core.wakeDueSnoozes() },
                    notify = { w ->
                        order += "notify"
                        w.map { it.noticeId }
                    },
                    ack = {
                        order += "ack"
                        core.ackWokenSnoozes(it)
                    },
                    replay = {
                        order += "replay $it"
                        1u
                    },
                )
            assertEquals(listOf("notify", "ack", "replay 1"), order)
            assertEquals(listOf(listOf(5L, 6L)), core.acks)
            assertEquals(1u, left)
        }

    @Test
    fun theWorkerAndAForegroundWakeAtOnceDoNotPostTheSameNoticeTwice() =
        runTest {
            // The worker's wake waits mid-call; the foreground wake starts meanwhile.
            val gate = CompletableDeferred<Unit>()
            core.gate = gate
            val worker =
                launch {
                    wakeInBackground(
                        wake = { core.wakeDueSnoozes() },
                        notify = ::post,
                        ack = { core.ackWokenSnoozes(it) },
                        replay = { 0u },
                    )
                }
            runCurrent()
            core.gate = null
            val foreground = launch { waker.wake() }
            runCurrent()
            gate.complete(Unit)
            advanceUntilIdle()
            worker.join()
            foreground.join()
            assertEquals(listOf(listOf(5L)), posted)
            assertEquals(listOf(listOf(5L)), core.acks)
        }

    @Test
    fun onlyTheNoticesPostedAreAcknowledged() =
        runTest {
            // #1368: the permission was revoked after notice 5 was posted.
            notifyAndAck(listOf(woken(5), woken(6)), { listOf(5L) }, { core.ackWokenSnoozes(it) })
            assertEquals(listOf(listOf(5L)), core.acks)
        }

    @Test
    fun nothingPostedMeansNoAck() =
        runTest {
            var acked = false
            notifyAndAck(listOf(woken(5), woken(6)), { emptyList() }, { acked = true })
            assertEquals(false, acked)
        }

    @Test
    fun theWorkerWorksOnTheCoreItIsGiven() =
        runTest {
            // #1387: the app's core, so the events reach the lists it shows. Its wake doesn't start the
            // app's own replay loop: the worker replays each account once and WorkManager retries.
            val result = snoozeWork(core, ::post, { scheduled += it }, now = { 0 }) { core.calls += "replay later" }
            // Nothing left: no replay job.
            assertEquals(listOf("wake without replay", "ack [5]", "replay 1", "next"), core.calls)
            assertEquals(listOf<Long?>(2_000), scheduled)
            assertEquals(ListenableWorker.Result.success(), result)
        }

    /**
     * #1874 QA: an overdue snooze the core reported as due but didn't wake (snoozed offline, never confirmed) made
     * the job schedule itself with delay 0, about 25 times a second. A next wake time already due when the wake
     * started is checked again later, never at once, even when the wake returns an earlier unacknowledged notice.
     */
    @Test
    fun aWakeNeverReschedulesItselfAtOnceForATimeItCouldNotTake() =
        runTest {
            for (pending in listOf(emptyList(), listOf(woken(6)))) {
                core.pending = pending
                core.next = 4_000
                val result = snoozeWork(core, { emptyList() }, { scheduled += it }, now = { 5_000 }) {}
                assertEquals(ListenableWorker.Result.success(), result)
            }
            assertEquals(listOf<Long?>(5_000 + SNOOZE_STUCK_RECHECK_SECS, 5_000 + SNOOZE_STUCK_RECHECK_SECS), scheduled)
        }

    /** #1874 QA: a next wake time still ahead is scheduled as it is. */
    @Test
    fun aWakeTimeAheadIsScheduledAsItIs() =
        runTest {
            core.pending = emptyList()
            core.next = 5_001
            snoozeWork(core, ::post, { scheduled += it }, now = { 5_000 }) {}
            assertEquals(listOf<Long?>(5_001), scheduled)
        }

    /** [snoozeWork] on [core], with the schedule and the replay job recorded in `core.calls`. */
    private suspend fun recordedSnoozeWork() =
        snoozeWork(core, ::post, { core.calls += "schedule $it" }, now = { 0 }) { core.calls += "replay later" }

    @Test
    fun actionsLeftAndNoNextWakeStartTheReplayJobBeforeTheCancel() =
        runTest {
            // #1470: schedule(null) cancels this very job, and WorkManager dropped its retry().
            core.left = 1u
            core.next = null
            assertEquals(ListenableWorker.Result.success(), recordedSnoozeWork())
            assertEquals(
                listOf("wake without replay", "ack [5]", "replay 1", "replay later", "next", "schedule null"),
                core.calls,
            )
            // Acknowledged all the same: the notice isn't posted again.
            assertEquals(listOf(listOf(5L)), core.acks)
        }

    @Test
    fun actionsLeftAndANextWakeStartTheReplayJobBeforeTheReplace() =
        runTest {
            core.left = 1u
            assertEquals(ListenableWorker.Result.success(), recordedSnoozeWork())
            assertEquals(
                listOf("wake without replay", "ack [5]", "replay 1", "replay later", "next", "schedule 2000"),
                core.calls,
            )
        }

    @Test
    fun theWakeJobRetriesWhenTheDatabaseFailsBeforeScheduling() =
        runTest {
            val failing =
                object : MailboxCore by core {
                    override suspend fun wakeDueSnoozesWithoutReplay(): List<WokenMessage> =
                        throw SnoozeFailure.Storage()
                }
            val result = snoozeWork(failing, ::post, { core.calls += "schedule $it" }) { core.calls += "replay later" }
            assertEquals(ListenableWorker.Result.retry(), result)
            assertEquals(emptyList<String>(), core.calls)
            // The failed wake has ended: a reschedule isn't left to it.
            waker.reschedule()
            assertEquals(listOf<Long?>(2_000), scheduled)
        }

    @Test
    fun theReplayJobReplaysEveryAccountWithServerWorkAndNothingElse() =
        runTest {
            core.serverWork = listOf(1L, 3L)
            assertEquals(ListenableWorker.Result.success(), snoozeReplayWork(core))
            // No wake, no notice, no ack, no schedule. The second read finds no account it hasn't replayed.
            assertEquals(
                listOf("accounts with server work", "replay 1", "replay 3", "accounts with server work"),
                core.calls,
            )
            assertEquals(emptyList<List<Long>>(), core.acks)
        }

    @Test
    fun theReplayJobRetriesWhileEitherAccountHasActionsLeft() =
        runTest {
            core.serverWork = listOf(1L, 3L)
            core.leftFor = { if (it == 3L) 1u else 0u }
            assertEquals(ListenableWorker.Result.retry(), snoozeReplayWork(core))
            assertEquals(
                listOf("accounts with server work", "replay 1", "replay 3", "accounts with server work"),
                core.calls,
            )
            core.leftFor = { if (it == 1L) 2u else 0u }
            assertEquals(ListenableWorker.Result.retry(), snoozeReplayWork(core))
        }

    @Test
    fun anAccountWokenDuringTheRunIsReplayedInTheSameRun() =
        runTest {
            // Account 2's wake asks for the job while this run goes on. This run replays it itself; the
            // request the wake appends only backs that up (and ends at once with nothing left).
            core.serverWork = listOf(1L)
            core.leftFor = {
                if (it == 1L) core.serverWork = listOf(1L, 2L)
                0u
            }
            assertEquals(ListenableWorker.Result.success(), snoozeReplayWork(core))
            assertEquals(
                listOf(
                    "accounts with server work",
                    "replay 1",
                    "accounts with server work",
                    "replay 2",
                    "accounts with server work",
                ),
                core.calls,
            )
        }

    @Test
    fun oneRunMakesAtMostItsPassesOverTheAccountListAndRetriesForAnAccountLeft() =
        runTest {
            // Each replay adds an account: the run still ends, and account 4, which joined during the
            // last pass, isn't dropped with a success (#1809 review).
            core.serverWork = listOf(1L)
            core.leftFor = {
                core.serverWork = core.serverWork + (it + 1)
                0u
            }
            assertEquals(ListenableWorker.Result.retry(), snoozeReplayWork(core))
            assertEquals(SNOOZE_REPLAY_PASSES + 1, core.calls.count { it == "accounts with server work" })
            assertEquals(listOf("replay 1", "replay 2", "replay 3"), core.calls.filter { it.startsWith("replay") })
        }

    @Test
    fun countsLeftThatWouldWrapRoundStillRetry() =
        runTest {
            // #1809 review: UInt.MAX_VALUE (the core's capped count) plus 1 is 0 as a sum.
            core.serverWork = listOf(1L, 2L)
            core.leftFor = { if (it == 1L) UInt.MAX_VALUE else 1u }
            assertEquals(ListenableWorker.Result.retry(), snoozeReplayWork(core))
            val left =
                wakeInBackground(
                    wake = { listOf(WokenMessage(1, 11, "a", "b", 1), WokenMessage(2, 12, "a", "b", 2)) },
                    notify = { woken -> woken.map { it.noticeId } },
                    ack = {},
                    replay = core::replayActionsNow,
                )
            assertEquals(UInt.MAX_VALUE, left)
        }

    @Test
    fun anAccountWhoseReplaySignsItOutIsRetriedOnceThenLeft() =
        runTest {
            // #1920: the job's side of an OAuth account whose refresh token is gone, with the core modelled.
            // Its replay fails ("sign in again", which counts as 1 left) and records the sign-out, so the
            // account drops out of the list. That the core records it is sync/token_gone_tests.rs's guard.
            core.serverWork = listOf(7L)
            core.leftFor = {
                core.serverWork = emptyList()
                1u
            }
            assertEquals(ListenableWorker.Result.retry(), snoozeReplayWork(core))
            assertEquals(listOf("accounts with server work", "replay 7", "accounts with server work"), core.calls)
            core.calls.clear()
            assertEquals(ListenableWorker.Result.success(), snoozeReplayWork(core, 1))
            assertEquals(listOf("accounts with server work"), core.calls)
        }

    @Test
    fun theReplayJobStopsRetryingAfterItsLastAttempt() =
        runTest {
            core.serverWork = listOf(1L)
            core.left = 1u
            assertEquals(ListenableWorker.Result.retry(), snoozeReplayWork(core, SNOOZE_REPLAY_ATTEMPTS - 2))
            assertEquals(ListenableWorker.Result.success(), snoozeReplayWork(core, SNOOZE_REPLAY_ATTEMPTS - 1))
            core.serverWorkFailure = SnoozeFailure.Storage()
            assertEquals(ListenableWorker.Result.retry(), snoozeReplayWork(core, SNOOZE_REPLAY_ATTEMPTS - 2))
            assertEquals(ListenableWorker.Result.success(), snoozeReplayWork(core, SNOOZE_REPLAY_ATTEMPTS - 1))
        }

    @Test
    fun anOlderRequestEndsWithoutReplayingWhenANewerOneIsQueued() =
        runTest {
            // #1830: the newer request behind it replays everything once this one ends.
            core.serverWork = listOf(1L)
            core.left = 1u
            assertEquals(ListenableWorker.Result.success(), snoozeReplayWork(core, 0, mine = 2) { 3 })
            assertEquals(emptyList<String>(), core.calls)
        }

    @Test
    fun anOlderRequestRetryingStopsOnceANewerOneIsAppended() =
        runTest {
            core.serverWork = listOf(1L)
            core.left = 1u
            // Its own retries, while it is the newest.
            assertEquals(ListenableWorker.Result.retry(), snoozeReplayWork(core, 2, mine = 1) { 1 })
            core.calls.clear()
            // A wake appended a newer request: run 3 ends at once, with no account read or replay.
            assertEquals(ListenableWorker.Result.success(), snoozeReplayWork(core, 3, mine = 1) { 2 })
            assertEquals(emptyList<String>(), core.calls)
        }

    @Test
    fun aRequestThatANewerOneIsAppendedBehindDuringItsRunEndsInsteadOfRetrying() =
        runTest {
            core.serverWork = listOf(1L)
            var latest = 1L
            // A wake appends a newer request while this run replays: the start check saw 1, the end sees 2.
            core.leftFor = {
                latest = 2
                1u
            }
            assertEquals(ListenableWorker.Result.success(), snoozeReplayWork(core, 2, mine = 1) { latest })
            assertEquals(
                listOf("accounts with server work", "replay 1", "accounts with server work"),
                core.calls,
            )
        }

    @Test
    fun aGenerationSavedLateNeverMovesTheNewestBack() {
        // Generation 1's store completing after 2 was saved leaves 2 the newest (#1921 review).
        assertEquals(false, SnoozeReplayWorker.supersedes(1, saved = 2))
        assertEquals(true, SnoozeReplayWorker.supersedes(1, saved = 0))
        assertEquals(true, SnoozeReplayWorker.supersedes(6, saved = 5))
        assertEquals(false, SnoozeReplayWorker.supersedes(Long.MAX_VALUE, saved = Long.MAX_VALUE))
    }

    @Test
    fun generationsSaturateRatherThanWrap() {
        assertEquals(1L, SnoozeReplayWorker.nextGeneration(0))
        assertEquals(Long.MAX_VALUE, SnoozeReplayWorker.nextGeneration(Long.MAX_VALUE - 1))
        assertEquals(Long.MAX_VALUE, SnoozeReplayWorker.nextGeneration(Long.MAX_VALUE))
    }

    @Test
    fun theNewestRequestRunsAsBefore() =
        runTest {
            core.serverWork = listOf(1L, 3L)
            core.leftFor = { if (it == 3L) 1u else 0u }
            assertEquals(ListenableWorker.Result.retry(), snoozeReplayWork(core, 0, mine = 4) { 4 })
            assertEquals(
                listOf("accounts with server work", "replay 1", "replay 3", "accounts with server work"),
                core.calls,
            )
        }

    @Test
    fun theReplayJobRetriesWhenTheDatabaseFails() =
        runTest {
            core.serverWork = listOf(1L)
            core.serverWorkFailure = SnoozeFailure.Storage()
            assertEquals(ListenableWorker.Result.retry(), snoozeReplayWork(core))
            assertEquals(listOf("accounts with server work"), core.calls)
        }

    @Test
    fun theReplayJobWithNothingLeftSucceedsWithoutReplaying() =
        runTest {
            assertEquals(ListenableWorker.Result.success(), snoozeReplayWork(core))
            assertEquals(listOf("accounts with server work"), core.calls)
        }

    @Test
    fun aWorkerCancelledMidWakeIsNotAcknowledged() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            core.gate = gate
            val job =
                launch {
                    wakeInBackground(
                        wake = { core.wakeDueSnoozes() },
                        notify = ::post,
                        ack = { core.ackWokenSnoozes(it) },
                        replay = { 0u },
                    )
                }
            runCurrent()
            job.cancel()
            gate.complete(Unit)
            advanceUntilIdle()
            assertEquals(emptyList<List<Long>>(), core.acks)
            assertEquals(emptyList<List<Long>>(), posted)
            assertEquals(listOf(woken(5)), core.wakeDueSnoozes())
        }
}
