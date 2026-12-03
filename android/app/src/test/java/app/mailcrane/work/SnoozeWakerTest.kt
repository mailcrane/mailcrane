package app.mailcrane.work

import app.mailcrane.core.CoreEvent
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MailboxCore
import app.mailcrane.core.MessageAction
import app.mailcrane.core.MessageSummary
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
private class FakeSnoozes : MailboxCore {
    var pending = listOf(woken(5))
    val acks = mutableListOf<List<Long>>()

    /** When set, [wakeDueSnoozes] waits for it, so a test can cancel the caller mid-call. */
    var gate: CompletableDeferred<Unit>? = null

    override suspend fun wakeDueSnoozes(): List<WokenMessage> {
        gate?.await()
        return pending
    }

    override suspend fun ackWokenSnoozes(noticeIds: List<Long>) {
        acks += noticeIds
        pending = pending.filterNot { it.noticeId in noticeIds }
    }

    override suspend fun nextSnoozeWake(): Long? = 2_000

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
    ) = emptyList<MessageSummary>()

    override suspend fun searchServer(
        folderId: Long,
        query: String,
    ) = 0

    override suspend fun searchAllAccounts(
        query: String,
        limit: Int,
    ) = emptyList<MessageSummary>()
}

@OptIn(ExperimentalCoroutinesApi::class)
class SnoozeWakerTest {
    private val core = FakeSnoozes()
    private val posted = mutableListOf<List<Long>>()
    private val scheduled = mutableListOf<Long?>()
    private val waker =
        SnoozeWaker(core, { w -> posted += w.map { it.noticeId } }, { scheduled += it })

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
            // SnoozeNotifier.notify returns without posting when notifications aren't allowed.
            val quiet = SnoozeWaker(core, {}, {})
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
                    notify = { order += "notify" },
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
                        notify = { w -> posted += w.map { it.noticeId } },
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
    fun aWorkerCancelledMidWakeIsNotAcknowledged() =
        runTest {
            val gate = CompletableDeferred<Unit>()
            core.gate = gate
            val job =
                launch {
                    wakeInBackground(
                        wake = { core.wakeDueSnoozes() },
                        notify = { w -> posted += w.map { it.noticeId } },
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
