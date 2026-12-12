package app.mailcrane.ui.message

import androidx.lifecycle.viewModelScope
import app.mailcrane.core.InviteAnswer
import app.mailcrane.core.InviteCore
import app.mailcrane.core.InviteFailure
import app.mailcrane.core.InviteUndoOutcome
import app.mailcrane.settings.FakeAppSettings
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Test

private data class Reply(
    val accountId: Long,
    val messageId: Long,
    val answer: InviteAnswer,
    val text: String,
    val delaySecs: Int,
)

internal class FakeInviteCore : InviteCore {
    val replies = mutableListOf<Any>()
    val undone = mutableListOf<Long>()
    var failure: Exception? = null
    var undoCrash: Exception? = null
    var undoOutcome = InviteUndoOutcome.UNDONE

    /** When set, a reply waits for it: the answer is still being queued. */
    var gate: CompletableDeferred<Unit>? = null

    override suspend fun reply(
        accountId: Long,
        messageId: Long,
        answer: InviteAnswer,
        text: String,
        delaySecs: Int,
    ): Long {
        replies += Reply(accountId, messageId, answer, text, delaySecs)
        gate?.await()
        failure?.let { throw it }
        return 900L + replies.size
    }

    override suspend fun undo(outboxId: Long): InviteUndoOutcome {
        undone += outboxId
        undoCrash?.let { throw it }
        return undoOutcome
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class InviteViewModelTest {
    private val core = FakeInviteCore()
    private val replies = InviteReplies()
    private var now = 5_000L

    private fun viewModel(undoSeconds: Int = 0) =
        InviteViewModel(core, FakeAppSettings(undoSendSeconds = undoSeconds), { now }, replies)

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun anAnswerGoesToTheOutboxWithUndoSendsDelayAndOffersUndoWithItsOwnText() =
        runTest(UnconfinedTestDispatcher()) {
            val changed = mutableListOf<Long>()
            val listening = backgroundScope.launch { replies.changes.collect { changed += it } }
            viewModel(undoSeconds = 10).answer(42, 7, InviteAnswer.ACCEPTED, "Accepted: Team sync")
            assertEquals(listOf(Reply(7, 42, InviteAnswer.ACCEPTED, "Accepted: Team sync", 10)), core.replies)
            assertEquals(InviteOutcome.Undoable(42, 901, "Accepted: Team sync", 10, 5_000, 1), replies.latest.value)
            // The card is read again for the core's answer; until then the buttons wait.
            assertEquals(listOf(42L), changed)
            assertEquals(mapOf(42L to true), replies.waiting.value)
            replies.cardRead(42)
            assertEquals(emptyMap<Long, Boolean>(), replies.waiting.value)
            listening.cancel()
        }

    @Test
    fun withUndoSendOffTheAnswerGoesAtOnceAndNothingIsOffered() =
        runTest {
            viewModel(undoSeconds = 0).answer(42, 7, InviteAnswer.DECLINED, "Declined: Team sync")
            assertEquals(0, (core.replies.single() as Reply).delaySecs)
            assertNull(replies.latest.value)
        }

    @Test
    fun aRefusedAnswerLeavesTheButtonsAndSaysWhy() =
        runTest {
            val vm = viewModel()
            val cases =
                listOf(
                    InviteFailure.NotAnAttendee() to InviteRefusal.NOT_ATTENDEE,
                    InviteFailure.NoOrganizer() to InviteRefusal.NO_ORGANIZER,
                    InviteFailure.AlreadyAnswered() to InviteRefusal.ALREADY_ANSWERED,
                    InviteFailure.EarlierReplySending() to InviteRefusal.EARLIER_SENDING,
                    InviteFailure.Storage() to InviteRefusal.OTHER,
                )
            cases.forEach { (failure, reason) ->
                core.failure = failure
                vm.answer(42, 7, InviteAnswer.ACCEPTED, "Accepted: Team sync")
                val said = replies.latest.value as InviteOutcome.Refused
                assertEquals(reason, said.reason)
                assertEquals("buttons back", emptyMap<Long, Boolean>(), replies.waiting.value)
                replies.shown(said)
            }
        }

    @Test
    fun aSecondTapSendsNoSecondAnswer() =
        runTest {
            core.gate = CompletableDeferred()
            val vm = viewModel()
            vm.answer(42, 7, InviteAnswer.ACCEPTED, "Accepted: Team sync")
            assertEquals("still being built", mapOf(42L to false), replies.waiting.value)
            // A read of the card meanwhile (from before the answer) doesn't free the buttons.
            replies.cardRead(42)
            vm.answer(42, 7, InviteAnswer.DECLINED, "Declined: Team sync")
            core.gate!!.complete(Unit)
            assertEquals(1, core.replies.size)
            // Queued, card not read again yet: still no second answer.
            vm.answer(42, 7, InviteAnswer.DECLINED, "Declined: Team sync")
            assertEquals(1, core.replies.size)
        }

    @Test
    fun undoneReadsTheCardAgainAndFreesTheButtons() =
        runTest(UnconfinedTestDispatcher()) {
            val changed = mutableListOf<Long>()
            val listening = backgroundScope.launch { replies.changes.collect { changed += it } }
            viewModel(undoSeconds = 10).answer(42, 7, InviteAnswer.ACCEPTED, "Accepted: Team sync")
            replies.undone(42)
            assertEquals(listOf(42L, 42L), changed)
            assertEquals(emptyMap<Long, Boolean>(), replies.waiting.value)
            listening.cancel()
        }

    /** #2039 review: never crash (AGENTS.md §3). Any other error is a refusal, and the buttons come back. */
    @Test
    fun anErrorThatIsntARefusalIsOneAndFreesTheButtons() =
        runTest {
            core.failure = IllegalStateException("uniffi internal")
            viewModel().answer(42, 7, InviteAnswer.ACCEPTED, "Accepted: Team sync")
            assertEquals(InviteRefusal.OTHER, (replies.latest.value as InviteOutcome.Refused).reason)
            assertEquals(emptyMap<Long, Boolean>(), replies.waiting.value)
        }

    /** #2039 review: the screen goes while the core queues the answer; it's still queued, with its Undo. */
    @Test
    fun anAnswerQueuedAsTheScreenGoesStillOffersUndo() =
        runTest {
            core.gate = CompletableDeferred()
            val vm = viewModel(undoSeconds = 10)
            vm.answer(42, 7, InviteAnswer.ACCEPTED, "Accepted: Team sync")
            vm.viewModelScope.cancel()
            core.gate!!.complete(Unit)
            assertEquals(InviteOutcome.Undoable(42, 901, "Accepted: Team sync", 10, 5_000, 1), replies.latest.value)
            assertEquals("waits for the card's read, not freed", mapOf(42L to true), replies.waiting.value)
        }

    /** #2039 self-review: a cancellation from inside the core (not the screen's) still frees the buttons. */
    @Test
    fun aCancellationFromTheCoreFreesTheButtons() =
        runTest {
            core.failure = CancellationException("timed out")
            viewModel().answer(42, 7, InviteAnswer.ACCEPTED, "Accepted: Team sync")
            assertEquals(emptyMap<Long, Boolean>(), replies.waiting.value)
        }

    @Test
    fun aNewerOutcomeStaysWhenAnOlderOneIsMarkedShown() {
        replies.offer(1, 901, "Accepted: A", 10, 0)
        val first = replies.latest.value!!
        replies.offer(2, 902, "Declined: B", 10, 0)
        replies.shown(first)
        assertEquals(902L, (replies.latest.value as InviteOutcome.Undoable).outboxId)
    }
}
