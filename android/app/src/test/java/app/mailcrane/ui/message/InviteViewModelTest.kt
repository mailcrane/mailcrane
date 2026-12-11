package app.mailcrane.ui.message

import app.mailcrane.core.InviteAnswer
import app.mailcrane.core.InviteCore
import app.mailcrane.core.InviteFailure
import app.mailcrane.settings.FakeAppSettings
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

private data class Reply(
    val accountId: Long,
    val messageId: Long,
    val answer: InviteAnswer,
    val text: String,
    val delaySecs: Int,
)

private class FakeInviteCore : InviteCore {
    val replies = mutableListOf<Reply>()
    val undone = mutableListOf<Long>()
    var failure: InviteFailure? = null
    var undoWorks = true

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

    override suspend fun undo(outboxId: Long): Boolean {
        undone += outboxId
        return undoWorks
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class InviteViewModelTest {
    private val core = FakeInviteCore()
    private var now = 5_000L

    private fun viewModel(undoSeconds: Int = 0) =
        InviteViewModel(core, FakeAppSettings(undoSendSeconds = undoSeconds)) {
            now
        }

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun anAnswerGoesToTheOutboxWithUndoSendsDelayAndOffersUndo() =
        runTest {
            val vm = viewModel(undoSeconds = 10)
            vm.answer(messageId = 42, accountId = 7, answer = InviteAnswer.ACCEPTED, text = "Accepted: Team sync")
            assertEquals(listOf(Reply(7, 42, InviteAnswer.ACCEPTED, "Accepted: Team sync", 10)), core.replies)
            assertEquals(mapOf(42L to InviteAnswer.ACCEPTED), vm.answers.value)
            assertEquals(
                listOf(InviteEffect.Undoable(42, 901, InviteAnswer.ACCEPTED, 10, 5_000)),
                vm.effects.items.value
                    .map { it.value },
            )
            assertTrue(vm.sending.value.isEmpty())
        }

    @Test
    fun withUndoSendOffTheAnswerGoesAtOnceAndNothingIsOffered() =
        runTest {
            val vm = viewModel(undoSeconds = 0)
            vm.answer(42, 7, InviteAnswer.DECLINED, "Declined: Team sync")
            assertEquals(0, core.replies.single().delaySecs)
            assertEquals(mapOf(42L to InviteAnswer.DECLINED), vm.answers.value)
            assertTrue(
                vm.effects.items.value
                    .isEmpty(),
            )
        }

    @Test
    fun aRefusedAnswerLeavesTheCardAsItWasAndSaysWhy() =
        runTest {
            val vm = viewModel(undoSeconds = 10)
            mapOf(
                InviteFailure.NotAnAttendee() to InviteRefusal.NOT_ATTENDEE,
                InviteFailure.NoOrganizer() to InviteRefusal.NO_ORGANIZER,
                InviteFailure.AlreadyAnswered() to InviteRefusal.ALREADY_ANSWERED,
                InviteFailure.EarlierReplySending() to InviteRefusal.EARLIER_SENDING,
                InviteFailure.Storage() to InviteRefusal.OTHER,
            ).forEach { (failure, reason) ->
                core.failure = failure
                vm.answer(42, 7, InviteAnswer.ACCEPTED, "Accepted: Team sync")
                assertTrue(vm.answers.value.isEmpty())
                assertTrue(vm.sending.value.isEmpty())
                assertEquals(
                    InviteEffect.Refused(reason),
                    vm.effects.items.value
                        .last()
                        .value,
                )
            }
        }

    @Test
    fun aSecondTapSendsNoSecondAnswer() =
        runTest {
            val vm = viewModel()
            val gate = CompletableDeferred<Unit>()
            core.gate = gate
            vm.answer(42, 7, InviteAnswer.ACCEPTED, "Accepted: Team sync")
            assertEquals(setOf(42L), vm.sending.value)
            vm.answer(42, 7, InviteAnswer.DECLINED, "Declined: Team sync")
            gate.complete(Unit)
            vm.answer(42, 7, InviteAnswer.TENTATIVE, "Maybe: Team sync")
            assertEquals(listOf(InviteAnswer.ACCEPTED), core.replies.map { it.answer })
            // Another message's invite isn't held up by it.
            vm.answer(43, 7, InviteAnswer.TENTATIVE, "Maybe: Lunch")
            assertEquals(mapOf(42L to InviteAnswer.ACCEPTED, 43L to InviteAnswer.TENTATIVE), vm.answers.value)
        }

    @Test
    fun undoTakesTheAnswerBackAndTheButtonsReturn() =
        runTest {
            val vm = viewModel(undoSeconds = 10)
            vm.answer(42, 7, InviteAnswer.ACCEPTED, "Accepted: Team sync")
            val offer =
                vm.effects.items.value
                    .single()
                    .value as InviteEffect.Undoable
            now += 4_000
            assertEquals(6_000L, vm.undoTimeLeft(offer))
            vm.undo(offer)
            assertEquals(listOf(901L), core.undone)
            assertTrue(vm.answers.value.isEmpty())
        }

    @Test
    fun undoTooLateKeepsTheAnswerAndSaysSo() =
        runTest {
            val vm = viewModel(undoSeconds = 10)
            vm.answer(42, 7, InviteAnswer.ACCEPTED, "Accepted: Team sync")
            val offer =
                vm.effects.items.value
                    .single()
                    .value as InviteEffect.Undoable
            core.undoWorks = false
            vm.undo(offer)
            assertEquals(mapOf(42L to InviteAnswer.ACCEPTED), vm.answers.value)
            assertEquals(
                InviteEffect.TooLateToUndo,
                vm.effects.items.value
                    .last()
                    .value,
            )
        }
}
