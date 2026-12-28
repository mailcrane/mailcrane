package app.mailcrane.ui.message

import androidx.lifecycle.viewModelScope
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.ComposeCore
import app.mailcrane.core.ComposeDraft
import app.mailcrane.core.DraftKind
import app.mailcrane.core.DraftSummary
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.OutboxEntry
import app.mailcrane.core.Priority
import app.mailcrane.core.RecipientInput
import app.mailcrane.core.ReplyKind
import app.mailcrane.core.SendFailure
import app.mailcrane.core.SendResult
import app.mailcrane.core.UndoSendOutcome
import app.mailcrane.core.UnsubscribeMailto
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.ui.components.UndoClock
import app.mailcrane.ui.compose.ComposePrefill
import app.mailcrane.ui.compose.ComposeResult
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.cancel
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Test

private class FakeSendCore : ComposeCore {
    val queued = mutableListOf<Pair<ComposeDraft, Int>>()
    val sent = mutableListOf<ComposeDraft>()
    var refuse = false

    val saved = mutableListOf<ComposeDraft>()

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

    override suspend fun saveDraft(
        draftId: Long?,
        draft: ComposeDraft,
    ): Long {
        saved += draft
        return 31
    }

    override suspend fun enqueueWithDelay(
        draft: ComposeDraft,
        delaySeconds: Int,
        draftId: Long?,
    ): Long {
        hold?.await()
        if (refuse) throw SendFailure.AccountNotFound()
        queued += draft to delaySeconds
        return 55
    }

    /** The next enqueue waits for this. */
    var hold: CompletableDeferred<Unit>? = null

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

    override suspend fun getDraft(draftId: Long): ComposeDraft = error("unused")

    override suspend fun openDraft(messageId: Long): Long = 0

    override suspend fun deleteDraft(draftId: Long) = Unit

    override suspend fun listDrafts(accountId: Long) = emptyList<DraftSummary>()

    override suspend fun listOutbox(accountId: Long) = emptyList<OutboxEntry>()

    override suspend fun retryOutbox(outboxId: Long) = Unit

    override suspend fun sendOutboxNow(outboxId: Long) = Unit

    override suspend fun deleteOutbox(outboxId: Long) = Unit

    override suspend fun editOutbox(outboxId: Long): Long = 0

    override suspend fun send(draft: ComposeDraft): SendResult {
        if (refuse) throw SendFailure.AccountNotFound()
        sent += draft
        return SendResult(emptyList())
    }
}

/** #1057: Send in the unsubscribe confirm goes through the outbox, as compose sends. */
@OptIn(ExperimentalCoroutinesApi::class)
class UnsubscribeSendViewModelTest {
    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    private val prefill = ComposePrefill(to = "unsub@lists.example.org", subject = "", body = "remove me")

    @Test
    fun aSecondSendForTheSameMessageWhileTheFirstIsOnItsWayIsIgnored() {
        // #1089 review: one email to the list per message; the outcome goes to UnsubscribeResults, which outlives
        // the screen, and another message's send isn't held up.
        val slow = CompletableDeferred<Unit>()
        val core = FakeSendCore().apply { hold = slow }
        val results = UnsubscribeResults()
        val vm =
            UnsubscribeSendViewModel(
                core,
                FakeAppSettings(undoSendSeconds = 10),
                UndoClock { 0L },
                results,
            )
        vm.send(messageId = 1, accountId = 4, prefill = prefill)
        vm.send(messageId = 1, accountId = 4, prefill = prefill)
        assertEquals(setOf(1L), results.sending.value)
        slow.complete(Unit)
        assertEquals(1, core.queued.size)
        assertEquals(1L, results.latest.value?.messageId)
        assertEquals(setOf(1L), results.sent.value)
        assertEquals(emptySet<Long>(), results.sending.value)
    }

    @Test
    fun aRefusedSendIsSaidAndTheMessageIsNotMarkedSent() {
        val core = FakeSendCore().apply { refuse = true }
        val results = UnsubscribeResults()
        val vm =
            UnsubscribeSendViewModel(
                core,
                FakeAppSettings(undoSendSeconds = 10),
                UndoClock { 0L },
                results,
            )
        vm.send(messageId = 2, accountId = 4, prefill = prefill)
        val outcome = results.latest.value
        assertEquals(2L, outcome?.messageId)
        assertNull("nothing sent", outcome?.result)
        assertEquals("the action stays", emptySet<Long>(), results.sent.value)
        assertEquals("#3162: said as failed", setOf(2L), vm.failed.value)
    }

    /**
     * #3162 review: a send cut off by the screen going away isn't a failed send; the email may still have gone, so
     * the email way stays offered and nothing points at the web page.
     */
    @Test
    fun aSendCutOffByTheScreenGoingIsNotAFailure() {
        val slow = CompletableDeferred<Unit>()
        val core = FakeSendCore().apply { hold = slow }
        val results = UnsubscribeResults()
        val vm =
            UnsubscribeSendViewModel(
                core,
                FakeAppSettings(undoSendSeconds = 10),
                UndoClock { 0L },
                results,
            )
        vm.send(messageId = 6, accountId = 4, prefill = prefill, webPage = true)
        vm.viewModelScope.cancel()
        assertEquals(emptySet<Long>(), results.sending.value)
        assertEquals("not a failure", emptySet<Long>(), vm.failed.value)
        assertEquals(false, results.latest.value?.webPage)
    }

    /**
     * #3162: a failed send is kept per message, says whether a web page is there to use instead, and a later send
     * that goes through takes it off; an Undo send or a queued send isn't a failure.
     */
    @Test
    fun aFailedSendIsKeptUntilOneGoesThrough() {
        val core = FakeSendCore().apply { refuse = true }
        val results = UnsubscribeResults()
        val vm =
            UnsubscribeSendViewModel(
                core,
                FakeAppSettings(undoSendSeconds = 0),
                UndoClock { 0L },
                results,
            )
        vm.send(messageId = 1, accountId = 4, prefill = prefill, webPage = true)
        assertEquals(true, results.latest.value?.webPage)
        vm.send(messageId = 3, accountId = 4, prefill = prefill)
        assertEquals(false, results.latest.value?.webPage)
        assertEquals(setOf(1L, 3L), vm.failed.value)
        core.refuse = false
        vm.send(messageId = 1, accountId = 4, prefill = prefill, webPage = true)
        assertEquals("message 3 is untouched", setOf(3L), vm.failed.value)
        assertEquals(setOf(1L), vm.sent.value)
        // Undo send on, and an Undoable or Queued result: never a failure.
        results.finish(5, ComposeResult.Undoable(55, 10, 0L))
        results.finish(6, ComposeResult.Queued)
        assertEquals(setOf(3L), vm.failed.value)
    }

    @Test
    fun withUndoSendOnItWaitsInTheOutboxAndOffersUndo() =
        runTest {
            val core = FakeSendCore()
            val vm =
                UnsubscribeSendViewModel(
                    core,
                    FakeAppSettings(undoSendSeconds = 10),
                    UndoClock { 500L },
                    UnsubscribeResults(),
                )
            assertEquals(ComposeResult.Undoable(55, 10, 500L), vm.sendNow(4, prefill))
            val (draft, delay) = core.queued.single()
            assertEquals(10, delay)
            assertEquals(4L, draft.accountId)
            assertEquals(listOf("unsub@lists.example.org"), draft.to)
            assertEquals("unsubscribe", draft.subject)
            assertEquals("remove me", draft.bodyText)
        }

    @Test
    fun withUndoSendOffItIsSentAtOnce() =
        runTest {
            val core = FakeSendCore()
            val vm =
                UnsubscribeSendViewModel(
                    core,
                    FakeAppSettings(undoSendSeconds = 0),
                    UndoClock { 0L },
                    UnsubscribeResults(),
                )
            assertEquals(ComposeResult.Sent(emptyList()), vm.sendNow(4, prefill.copy(subject = "Unsubscribe me")))
            assertEquals("Unsubscribe me", core.sent.single().subject)
        }

    @Test
    fun aRefusalIsNothingSent() =
        runTest {
            val core = FakeSendCore().apply { refuse = true }
            val vm =
                UnsubscribeSendViewModel(
                    core,
                    FakeAppSettings(undoSendSeconds = 10),
                    UndoClock { 0L },
                    UnsubscribeResults(),
                )
            assertNull(vm.sendNow(4, prefill))
        }

    @Test
    fun anotherAccountsMessageIsSentFromThatAccount() {
        // #1785: account 2's message, opened in account 1's mailbox (a search of every account): the dialog's Send
        // queues a draft from account 2, the message's own, never the screen's.
        val core = FakeSendCore()
        val results = UnsubscribeResults()
        val vm = UnsubscribeSendViewModel(core, FakeAppSettings(undoSendSeconds = 10), UndoClock { 0L }, results)
        val message =
            MessageDetail(
                priority = Priority.NORMAL,
                id = 6,
                folderId = 20,
                from = MessageAddress("News", "news@lists.example.org"),
                to = emptyList(),
                cc = emptyList(),
                date = 1_764_700_000,
                subject = "Weekly news",
                isSeen = true,
                isFlagged = false,
                body = MessageBody.Plain("Hello"),
                attachments = emptyList(),
                accountId = 2,
            )
        val accounts = listOf(AccountSummary(1, "ann@example.org", "Ann"), AccountSummary(2, "bo@example.net", "Bo"))
        val mailto = UnsubscribeMailto("unsub@lists.example.org", null, null)
        val direct = checkNotNull(directUnsubscribeFor(message, mailto, accounts)) { "a direct Send is offered" }
        assertEquals("bo@example.net", direct.from)
        vm.send(message.id, direct.accountId, direct.prefill)
        val (draft, _) = core.queued.single()
        assertEquals(2L, draft.accountId)
        assertEquals(setOf(6L), results.sent.value)
    }
}
