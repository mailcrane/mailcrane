package app.mailcrane.ui.compose

import app.mailcrane.core.AccountSummary
import app.mailcrane.core.ComposeCore
import app.mailcrane.core.ComposeDraft
import app.mailcrane.core.DraftKind
import app.mailcrane.core.DraftSummary
import app.mailcrane.core.InviteUndoOutcome
import app.mailcrane.core.OutboxEntry
import app.mailcrane.core.OutboxFailure
import app.mailcrane.core.Priority
import app.mailcrane.core.RecipientInput
import app.mailcrane.core.ReplyKind
import app.mailcrane.core.SendResult
import app.mailcrane.core.UndoSendOutcome
import app.mailcrane.ui.message.FakeInviteCore
import app.mailcrane.ui.message.InviteReplies
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test

/**
 * [undoSend] takes back [waiting], or what [gate] completes with once it does, as draft [newDraftId] (recorded in
 * [saved]); null is too late. With [failure] it throws that instead, as the core does when nothing could change.
 */
internal class FakeUndoCore(
    val waiting: ComposeDraft?,
    private val newDraftId: Long = 31,
    private val gate: CompletableDeferred<ComposeDraft?>? = null,
    var failure: Exception? = null,
) : ComposeCore {
    /** The drafts Undo made. */
    val saved = mutableListOf<ComposeDraft>()

    /** The outbox ids Undo was asked for. */
    val cancelled = mutableListOf<Long>()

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

    override suspend fun undoSend(outboxId: Long): UndoSendOutcome {
        cancelled += outboxId
        val draft = if (gate != null) gate.await() else waiting
        failure?.let { throw it }
        return if (draft == null) {
            UndoSendOutcome.TooLate
        } else {
            saved += draft
            UndoSendOutcome.Draft(newDraftId)
        }
    }

    override suspend fun saveDraft(
        draftId: Long?,
        draft: ComposeDraft,
    ): Long = error("Undo send saves the draft in the core, with the outbox change (#1151)")

    override suspend fun enqueueWithDelay(
        draft: ComposeDraft,
        delaySeconds: Int,
        draftId: Long?,
    ): Long = 0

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

    override suspend fun send(draft: ComposeDraft) = SendResult(emptyList())
}

@OptIn(ExperimentalCoroutinesApi::class)
class UndoSendViewModelTest {
    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    private val waiting =
        ComposeDraft(
            1,
            listOf("bob@example.net"),
            emptyList(),
            listOf("c@example.com"),
            "Oops",
            "Body",
            priority = Priority.NORMAL,
        )

    @Test
    fun undoReopensTheMessageAsADraftExactlyAsItWas() =
        runTest {
            val core = FakeUndoCore(waiting)
            val vm = UndoSendViewModel(core)
            vm.undo(77, 1)
            assertEquals(listOf(UndoResult.Draft(1, 31)), vm.results.value)
            assertEquals(listOf(waiting), core.saved)
            vm.resultShown()
            assertEquals("applied once", emptyList<UndoResult>(), vm.results.value)
        }

    @Test
    fun tooLateSaysSo() =
        runTest {
            val vm = UndoSendViewModel(FakeUndoCore(null))
            vm.undo(77, 1)
            assertEquals(listOf(UndoResult.TooLate(1)), vm.results.value)
        }

    /** #1151: when the core couldn't take it back, nothing changed: the user hears it will be sent, never "Already sent". */
    @Test
    fun aFailedUndoSaysTheMessageWillBeSent() =
        runTest {
            val core = FakeUndoCore(waiting, failure = OutboxFailure.Storage())
            val vm = UndoSendViewModel(core)
            vm.undo(77, 1)
            assertEquals(listOf(UndoResult.Failed(1)), vm.results.value)
            assertEquals("no draft made", emptyList<ComposeDraft>(), core.saved)
        }

    /**
     * #1168 review: a failed Undo isn't run again by the snackbar's second ask (#1135), which would otherwise open the
     * draft after "It will be sent" or say it twice.
     */
    @Test
    fun aFailedUndoIsNotRunAgainBySecondAsk() =
        runTest {
            val core = FakeUndoCore(waiting, failure = OutboxFailure.Storage())
            val vm = UndoSendViewModel(core)
            vm.undo(77, 1)
            core.failure = null
            vm.undo(77, 1)
            assertEquals("one result only", listOf(UndoResult.Failed(1)), vm.results.value)
            assertEquals("no draft made", emptyList<ComposeDraft>(), core.saved)
        }

    /** #1135: the tap's click and the snackbar's coroutine both ask; the message is taken back once. */
    @Test
    fun askedTwiceForOneSendItRunsOnce() =
        runTest {
            val core = FakeUndoCore(waiting)
            val vm = UndoSendViewModel(core)
            vm.undo(77, 1)
            vm.undo(77, 1)
            assertEquals(listOf(77L), core.cancelled)
            assertEquals("one result only", listOf(UndoResult.Draft(1, 31)), vm.results.value)
            vm.undo(78, 1)
            assertEquals("another send has its own Undo", listOf(77L, 78L), core.cancelled)
        }

    /** #263: an invite's answer is taken out of the outbox, no draft, and its card is freed and read again. */
    @Test
    fun anInviteAnswersUndoTakesItBackWithoutADraft() =
        runTest {
            val core = FakeUndoCore(waiting)
            val invites = FakeInviteCore()
            val replies = InviteReplies()
            replies.start(42)
            replies.queued(42)
            val vm = UndoSendViewModel(core, invites, replies)
            vm.undo(901, 1, inviteMessageId = 42)
            vm.undo(901, 1, inviteMessageId = 42)
            assertEquals("once", listOf(901L), invites.undone)
            assertEquals("no message undo", emptyList<Long>(), core.cancelled)
            assertEquals(listOf(UndoResult.Invite(1, InviteUndoOutcome.UNDONE)), vm.results.value)
            assertEquals(emptyMap<Long, Boolean>(), replies.waiting.value)
        }

    @Test
    fun anInviteAnswersUndoTooLateOrFailedSaysWhichAndKeepsTheAnswer() =
        runTest {
            val invites = FakeInviteCore()
            val replies = InviteReplies()
            val vm = UndoSendViewModel(FakeUndoCore(waiting), invites, replies)
            invites.undoOutcome = InviteUndoOutcome.TOO_LATE
            vm.undo(901, 1, inviteMessageId = 42)
            invites.undoOutcome = InviteUndoOutcome.FAILED
            vm.undo(902, 1, inviteMessageId = 43)
            assertEquals(
                listOf(
                    UndoResult.Invite(1, InviteUndoOutcome.TOO_LATE),
                    UndoResult.Invite(1, InviteUndoOutcome.FAILED),
                ),
                vm.results.value,
            )
        }

    /** #2039 review: an error from the core's Undo is "failed", never a crash. */
    @Test
    fun anInviteUndoThatThrowsSaysItFailed() =
        runTest {
            val invites = FakeInviteCore().apply { undoCrash = IllegalStateException("uniffi internal") }
            val vm = UndoSendViewModel(FakeUndoCore(waiting), invites, InviteReplies())
            vm.undo(901, 1, inviteMessageId = 42)
            assertEquals(listOf(UndoResult.Invite(1, InviteUndoOutcome.FAILED)), vm.results.value)
        }
}
