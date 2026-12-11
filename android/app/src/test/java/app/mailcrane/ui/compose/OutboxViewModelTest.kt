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
import app.mailcrane.core.ScheduledBy
import app.mailcrane.core.SendResult
import app.mailcrane.core.UNDO_WINDOW_MS
import app.mailcrane.core.UndoSendOutcome
import app.mailcrane.ui.messagelist.TestUndoClock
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
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

private fun entry(
    id: Long,
    state: OutboxEntryState,
    error: String? = null,
    attempts: UInt = 0u,
    sendAt: Long? = null,
) = OutboxEntry(id, "bob@example.net", "Subject $id", state, error, attempts, 0, sendAt, null, false)

internal class FakeOutboxCore : ComposeCore {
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

    // Held after Delete, as the core holds them, until Undo puts them back (#1364).
    val held = mutableMapOf<Long, OutboxEntry>()

    // When set, the row is claimed by the sender just before Delete reaches the core (#1364).
    var claimedBeforeDelete: Long? = null

    override suspend fun deleteOutbox(outboxId: Long) {
        if (outboxId == 99L) throw OutboxFailure.NotFound()
        if (outboxId == claimedBeforeDelete) {
            val i = entries.indexOfFirst { it.id == outboxId }
            entries[i] = entries[i].copy(state = OutboxEntryState.SENDING)
            throw OutboxFailure.NotFound()
        }
        val i = entries.indexOfFirst { it.id == outboxId }
        held[outboxId] = entries.removeAt(i)
    }

    override suspend fun undoDeleteOutbox(
        outboxId: Long,
        sendAt: Long?,
    ): Boolean {
        calls += "undo delete $outboxId at $sendAt"
        val entry = held.remove(outboxId) ?: return false
        entries += entry
        entries.sortBy { it.id }
        return true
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
        val vm = OutboxViewModel(core, emptyFlow(), 1, TestUndoClock())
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
        val vm = OutboxViewModel(core, changes, 1, TestUndoClock())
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
        val vm = OutboxViewModel(core, changes, 1, TestUndoClock())
        vm.refresh()
        core.readFails = true
        changes.tryEmit(1)
        assertEquals(listOf(1L, 2L), vm.entries.value.map { it.id })
    }

    @Test
    fun anotherAccountsChangeIsIgnored() {
        val core = FakeOutboxCore()
        val changes = MutableSharedFlow<Long>(extraBufferCapacity = 8)
        val vm = OutboxViewModel(core, changes, 1, TestUndoClock())
        vm.refresh()
        val reads = core.reads
        changes.tryEmit(2)
        assertEquals(reads, core.reads)
        assertEquals(listOf(1L, 2L), vm.entries.value.map { it.id })
    }

    @Test
    fun theLatestReadWinsWhenReadsOverlap() {
        val core = FakeOutboxCore()
        val vm = OutboxViewModel(core, emptyFlow(), 1, TestUndoClock())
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
    fun deleteHidesTheRowAndUndoInTheWindowBringsItBackOnce() {
        // #1364: Delete removed a written message for good, with no Undo.
        val core = FakeOutboxCore()
        val clock = TestUndoClock(1_000)
        val vm = OutboxViewModel(core, emptyFlow(), 1, clock)
        vm.refresh()
        val before = vm.entries.value

        vm.delete(2)
        assertEquals(listOf(1L), vm.entries.value.map { it.id })
        val offer = vm.undo.value!!
        assertEquals(OutboxUndoOffer(2, 1_000, null), offer)

        clock.now = 1_000 + UNDO_WINDOW_MS - 1
        assertEquals(1L, vm.undoTimeLeft(offer))
        vm.undoOnce(offer)
        // The tap's click and the snackbar's coroutine both ask (#1135): one restore.
        vm.undoOnce(offer)
        assertEquals(listOf("undo delete 2 at null"), core.calls)
        assertEquals(before, vm.entries.value)
        assertNull(vm.undo.value)
        assertTrue(
            vm.notices.items.value
                .isEmpty(),
        )
    }

    @Test
    fun undoAfterTheWindowDoesNotReachTheCore() {
        val core = FakeOutboxCore()
        val clock = TestUndoClock(1_000)
        val vm = OutboxViewModel(core, emptyFlow(), 1, clock)
        vm.refresh()
        vm.delete(2)
        val offer = vm.undo.value!!
        clock.now = 1_000 + UNDO_WINDOW_MS
        vm.undoOnce(offer)
        assertTrue(core.calls.isEmpty())
        assertEquals(listOf(1L), vm.entries.value.map { it.id })
        assertEquals(
            listOf(app.mailcrane.R.string.outbox_delete_too_late),
            vm.notices.items.value
                .map { it.value },
        )
    }

    @Test
    fun aLateCoreUndoSaysSoAndTheDeleteStands() {
        val core = FakeOutboxCore()
        val vm = OutboxViewModel(core, emptyFlow(), 1, TestUndoClock(1_000))
        vm.refresh()
        vm.delete(2)
        core.held.clear() // purged meanwhile
        vm.undoOnce(vm.undo.value!!)
        assertEquals(listOf(1L), vm.entries.value.map { it.id })
        assertEquals(
            listOf(app.mailcrane.R.string.outbox_delete_too_late),
            vm.notices.items.value
                .map { it.value },
        )
    }

    @Test
    fun aSecondDeleteReplacesTheFirstOffer() {
        val core = FakeOutboxCore()
        val clock = TestUndoClock(1_000)
        val vm = OutboxViewModel(core, emptyFlow(), 1, clock)
        vm.refresh()
        vm.delete(1)
        clock.now = 2_000
        vm.delete(2)
        assertEquals(OutboxUndoOffer(2, 2_000, null), vm.undo.value)
        assertTrue(vm.entries.value.isEmpty())
        vm.undoOnce(vm.undo.value!!)
        // Only the second comes back; the first delete stands.
        assertEquals(listOf(2L), vm.entries.value.map { it.id })
        assertEquals(listOf("undo delete 2 at null"), core.calls)
    }

    @Test
    fun aScheduledMessageComesBackWithItsTime() {
        val core = FakeOutboxCore()
        core.entries += entry(3, OutboxEntryState.QUEUED, sendAt = 1_900_000_000)
        val vm = OutboxViewModel(core, emptyFlow(), 1, TestUndoClock(1_000))
        vm.refresh()
        vm.delete(3)
        vm.undoOnce(vm.undo.value!!)
        assertEquals(listOf("undo delete 3 at 1900000000"), core.calls)
    }

    @Test
    fun aMessageBeingSentIsNotDeletedAndSaysSo() {
        // The sender claimed it between the list and the tap: no Undo, a notice, and the row says Sending.
        val core = FakeOutboxCore()
        core.claimedBeforeDelete = 2
        val vm = OutboxViewModel(core, emptyFlow(), 1, TestUndoClock(1_000))
        vm.refresh()
        vm.delete(2)
        assertNull(vm.undo.value)
        assertEquals(
            OutboxEntryState.SENDING,
            vm.entries.value
                .single { it.id == 2L }
                .state,
        )
        assertEquals(
            listOf(app.mailcrane.R.string.outbox_already_sending),
            vm.notices.items.value
                .map { it.value },
        )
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
        // #1493: a missing password and an account with no server each say so; neither is "login refused".
        assertEquals(
            app.mailcrane.R.string.outbox_failed_missing_password,
            outboxStatus(entry(1, OutboxEntryState.FAILED, "missing_credentials")),
        )
        assertEquals(
            app.mailcrane.R.string.outbox_failed_no_server,
            outboxStatus(entry(1, OutboxEntryState.FAILED, "no_server")),
        )
        // #1661: a From the account can't send as says so, not just "not sent".
        assertEquals(
            app.mailcrane.R.string.outbox_failed_sender,
            outboxStatus(entry(1, OutboxEntryState.FAILED, "invalid_sender")),
        )
        assertEquals(
            app.mailcrane.R.string.outbox_failed_no_key_for_alias,
            outboxStatus(entry(1, OutboxEntryState.FAILED, "no_key_for_alias")),
        )
        // #1601: secure storage locked for a whole day, and a storage failure, each say so; neither is "the server
        // refused it", since nothing reached a server.
        assertEquals(
            app.mailcrane.R.string.outbox_failed_secrets_unavailable,
            outboxStatus(entry(1, OutboxEntryState.FAILED, "secrets_unavailable")),
        )
        assertEquals(
            app.mailcrane.R.string.outbox_failed_storage,
            outboxStatus(entry(1, OutboxEntryState.FAILED, "storage")),
        )
        assertTrue(canRetry(entry(1, OutboxEntryState.FAILED, "secrets_unavailable")))
        // Retry is offered except where it can only fail again.
        assertTrue(canRetry(entry(1, OutboxEntryState.FAILED, "auth")))
        assertTrue(canRetry(entry(1, OutboxEntryState.FAILED, "missing_credentials")))
        assertTrue(canRetry(entry(1, OutboxEntryState.NOT_SAVED)))
        assertFalse(canRetry(entry(1, OutboxEntryState.FAILED, "no_server")))
        // #1680 review: an unusable sender keeps Retry (on IMAP, the account's address is fixed in settings); a From
        // with no key to sign as fails the same way until the message is edited.
        assertTrue(canRetry(entry(1, OutboxEntryState.FAILED, "invalid_sender")))
        assertFalse(canRetry(entry(1, OutboxEntryState.FAILED, "no_key_for_alias")))
        assertFalse(canRetry(entry(1, OutboxEntryState.QUEUED, "network", 1u)))
        // A server that can't be reached stays queued, to be tried again.
        assertEquals(
            app.mailcrane.R.string.outbox_will_retry,
            outboxStatus(entry(1, OutboxEntryState.QUEUED, "timeout", 1u)),
        )
        assertEquals(app.mailcrane.R.string.outbox_not_saved, outboxStatus(entry(1, OutboxEntryState.NOT_SAVED)))
        // #1940: a hand-over to the server that failed for now keeps its error code but stays undecided, to be
        // asked again: it reads as "checking", not as an error or a retry.
        assertEquals(
            app.mailcrane.R.string.outbox_scheduled_undecided,
            outboxStatus(
                entry(1, OutboxEntryState.QUEUED, "refused_temporary", sendAt = 1_800_003_600)
                    .copy(scheduledBy = ScheduledBy.UNDECIDED),
            ),
        )
    }
}
