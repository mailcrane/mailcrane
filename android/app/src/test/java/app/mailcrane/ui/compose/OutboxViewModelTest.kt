package app.mailcrane.ui.compose

import app.mailcrane.core.AccountSummary
import app.mailcrane.core.ComposeCore
import app.mailcrane.core.ComposeDraft
import app.mailcrane.core.DraftKind
import app.mailcrane.core.DraftSummary
import app.mailcrane.core.OutboxEntry
import app.mailcrane.core.OutboxEntryState
import app.mailcrane.core.OutboxFailure
import app.mailcrane.core.RecipientInput
import app.mailcrane.core.ReplyKind
import app.mailcrane.core.SendResult
import app.mailcrane.core.UndoSendOutcome
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

private fun entry(
    id: Long,
    state: OutboxEntryState,
    error: String? = null,
    attempts: UInt = 0u,
) = OutboxEntry(id, "bob@example.net", "Subject $id", state, error, attempts, 0, null, null, false)

private class FakeOutboxCore : ComposeCore {
    val entries = mutableListOf(entry(1, OutboxEntryState.FAILED, "refused", 1u), entry(2, OutboxEntryState.QUEUED))
    val calls = mutableListOf<String>()
    var reads = 0

    // When set, the next read waits for it and returns what it gives, not the queue (#1358).
    var slowRead: CompletableDeferred<List<OutboxEntry>>? = null

    var readFails = false

    override suspend fun listOutbox(accountId: Long): List<OutboxEntry> {
        reads++
        if (readFails) throw OutboxFailure.NotFound()
        slowRead?.let {
            slowRead = null
            return it.await()
        }
        return entries.toList()
    }

    override suspend fun retryOutbox(outboxId: Long) {
        calls += "retry $outboxId"
    }

    override suspend fun sendOutboxNow(outboxId: Long) {
        calls += "send now $outboxId"
    }

    override suspend fun deleteOutbox(outboxId: Long) {
        if (outboxId == 99L) throw OutboxFailure.NotFound()
        entries.removeAll { it.id == outboxId }
    }

    override suspend fun editOutbox(outboxId: Long): Long {
        entries.removeAll { it.id == outboxId }
        return 500 + outboxId
    }

    override suspend fun listAccounts() = emptyList<AccountSummary>()

    override fun parseRecipients(
        text: String,
        whole: Boolean,
    ) = RecipientInput(emptyList(), text)

    override suspend fun prepareReply(
        messageId: Long,
        kind: ReplyKind,
        quoteHeader: String,
    ): ComposeDraft = error("unused")

    override suspend fun signatureFor(accountId: Long): String? = null

    override fun applySignature(
        body: String,
        signature: String?,
        kind: DraftKind,
    ) = body

    override fun swapSignature(
        body: String,
        old: String?,
        new: String?,
        quoteHeader: String?,
        kind: DraftKind?,
    ) = body

    override suspend fun saveDraft(
        draftId: Long?,
        draft: ComposeDraft,
    ): Long = 0

    override suspend fun getDraft(draftId: Long): ComposeDraft = error("unused")

    override suspend fun openDraft(messageId: Long): Long = 0

    override suspend fun deleteDraft(draftId: Long) = Unit

    override suspend fun listDrafts(accountId: Long) = emptyList<DraftSummary>()

    override suspend fun send(draft: ComposeDraft) = SendResult(emptyList())

    override suspend fun enqueueWithDelay(
        draft: ComposeDraft,
        delaySeconds: Int,
        draftId: Long?,
    ): Long = 0

    override suspend fun scheduleMessage(
        draft: ComposeDraft,
        sendAt: Long,
    ): Long {
        scheduled += draft to sendAt
        return 88
    }

    override suspend fun rescheduleOutbox(
        outboxId: Long,
        sendAt: Long,
    ) = Unit

    val scheduled = mutableListOf<Pair<ComposeDraft, Long>>()

    override suspend fun undoSend(outboxId: Long): UndoSendOutcome = UndoSendOutcome.TooLate
}

@OptIn(ExperimentalCoroutinesApi::class)
class OutboxViewModelTest {
    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun listsRetriesEditsAndDeletes() {
        val core = FakeOutboxCore()
        val vm = OutboxViewModel(core, emptyFlow(), 1)
        vm.refresh()
        assertEquals(listOf(1L, 2L), vm.entries.value.map { it.id })

        vm.retry(1)
        assertEquals(listOf("retry 1"), core.calls)
        // Send now has its own call (#1307 review): it never queues a message being sent again.
        vm.sendNow(2)
        assertEquals(listOf("retry 1", "send now 2"), core.calls)

        var draft: Long? = null
        vm.edit(1) { draft = it }
        assertEquals(501L, draft)
        assertEquals(listOf(2L), vm.entries.value.map { it.id })

        vm.delete(99) // busy or gone: no crash, the list stays true
        vm.delete(2)
        assertTrue(vm.entries.value.isEmpty())
    }

    @Test
    fun aSenderChangeReReadsTheOpenOutbox() {
        // #1358: the screen kept the list it had when opened while the sender sent and failed tries.
        val core = FakeOutboxCore()
        val changes = MutableSharedFlow<Long>(extraBufferCapacity = 8)
        val vm = OutboxViewModel(core, changes, 1)
        vm.refresh()
        assertEquals(listOf(1L, 2L), vm.entries.value.map { it.id })

        // Row 2's first try failed: "Couldn't send yet" now, not "Waiting to send".
        core.entries[1] = entry(2, OutboxEntryState.QUEUED, "network", 1u)
        changes.tryEmit(1)
        assertEquals(core.entries, vm.entries.value)

        // Row 1 was sent: it leaves the screen.
        core.entries.removeAt(0)
        changes.tryEmit(1)
        assertEquals(core.entries, vm.entries.value)
        assertEquals(listOf(2L), vm.entries.value.map { it.id })
    }

    @Test
    fun aFailedReadKeepsTheListShown() {
        // #1358 review: a read that fails mid-send must not show an empty Outbox.
        val core = FakeOutboxCore()
        val changes = MutableSharedFlow<Long>(extraBufferCapacity = 8)
        val vm = OutboxViewModel(core, changes, 1)
        vm.refresh()
        core.readFails = true
        changes.tryEmit(1)
        assertEquals(listOf(1L, 2L), vm.entries.value.map { it.id })
    }

    @Test
    fun anotherAccountsChangeIsIgnored() {
        val core = FakeOutboxCore()
        val changes = MutableSharedFlow<Long>(extraBufferCapacity = 8)
        val vm = OutboxViewModel(core, changes, 1)
        vm.refresh()
        val reads = core.reads
        changes.tryEmit(2)
        assertEquals(reads, core.reads)
        assertEquals(listOf(1L, 2L), vm.entries.value.map { it.id })
    }

    @Test
    fun theLatestReadWinsWhenReadsOverlap() {
        val core = FakeOutboxCore()
        val vm = OutboxViewModel(core, emptyFlow(), 1)
        val old = listOf(entry(7, OutboxEntryState.QUEUED))
        val slow = CompletableDeferred<List<OutboxEntry>>()
        core.slowRead = slow
        vm.refresh() // waits on the slow read
        vm.refresh() // a newer read, done at once
        assertEquals(listOf(1L, 2L), vm.entries.value.map { it.id })
        slow.complete(old) // the older read finishes last and must not win
        assertEquals(listOf(1L, 2L), vm.entries.value.map { it.id })
    }

    @Test
    fun statusTextExplainsEachState() {
        assertEquals(app.mailcrane.R.string.outbox_waiting, outboxStatus(entry(1, OutboxEntryState.QUEUED)))
        assertEquals(
            app.mailcrane.R.string.outbox_will_retry,
            outboxStatus(entry(1, OutboxEntryState.QUEUED, "network", 2u)),
        )
        assertEquals(app.mailcrane.R.string.outbox_sending, outboxStatus(entry(1, OutboxEntryState.SENDING)))
        assertEquals(
            app.mailcrane.R.string.outbox_failed_auth,
            outboxStatus(entry(1, OutboxEntryState.FAILED, "auth")),
        )
        assertEquals(app.mailcrane.R.string.outbox_failed, outboxStatus(entry(1, OutboxEntryState.FAILED, "refused")))
        assertEquals(app.mailcrane.R.string.outbox_not_saved, outboxStatus(entry(1, OutboxEntryState.NOT_SAVED)))
    }
}
