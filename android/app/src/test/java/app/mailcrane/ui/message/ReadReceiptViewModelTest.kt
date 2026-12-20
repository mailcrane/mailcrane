package app.mailcrane.ui.message

import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.Priority
import app.mailcrane.core.ReceiptCore
import app.mailcrane.core.ReceiptFailure
import app.mailcrane.core.ReceiptRequest
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** The core's read receipt calls, as a list of what was asked (#264). */
internal class FakeReceiptCore : ReceiptCore {
    /** (account id, message id) of each Send. */
    val sent = mutableListOf<Pair<Long, Long>>()

    /** Message ids of each Don't send. */
    val declined = mutableListOf<Long>()

    var failure: Exception? = null

    /** When set, an answer waits for it: it's still being queued. */
    var gate: CompletableDeferred<Unit>? = null

    override suspend fun send(
        accountId: Long,
        messageId: Long,
    ) {
        sent += accountId to messageId
        gate?.await()
        failure?.let { throw it }
    }

    override suspend fun decline(
        accountId: Long,
        messageId: Long,
    ) {
        declined += messageId
        gate?.await()
        failure?.let { throw it }
    }
}

private const val ACCOUNT = 3L
private const val ID = 41L

private fun detail(request: ReceiptRequest?) =
    MessageDetail(
        priority = Priority.NORMAL,
        id = ID,
        folderId = 7,
        accountId = ACCOUNT,
        from = MessageAddress("Ana", "ana@example.org"),
        to = listOf(MessageAddress("", "bob@example.com")),
        cc = emptyList(),
        date = 1_772_445_600,
        subject = "Hi",
        isSeen = true,
        isFlagged = false,
        body = MessageBody.Plain("Hello", quoted = null),
        attachments = emptyList(),
        receiptRequest = request,
    )

/** #264: the read receipt banner's Send and Don't send, against a fake core. */
@OptIn(ExperimentalCoroutinesApi::class)
class ReadReceiptViewModelTest {
    private val core = FakeReceiptCore()
    private val asked = ReceiptRequest(sendTo = "ana@example.org")

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    @After
    fun tearDown() = Dispatchers.resetMain()

    @Test
    fun theBannerShowsOnlyWhenTheSenderAskedForAReceipt() {
        val vm = ReadReceiptViewModel(core)
        assertNull(receiptOffer(detail(null), vm.answered.value))
        assertNull(receiptOffer(null, vm.answered.value))
        assertEquals(asked, receiptOffer(detail(asked), vm.answered.value))
        // Opening it sent and declined nothing (#264, #263: nothing goes because a message was opened).
        assertEquals(emptyList<Pair<Long, Long>>(), core.sent)
        assertEquals(emptyList<Long>(), core.declined)
    }

    @Test
    fun sendCallsTheCoreOnceAndHidesTheBanner() {
        val vm = ReadReceiptViewModel(core)
        vm.send(ID, ACCOUNT)
        vm.send(ID, ACCOUNT)
        assertEquals(listOf(ACCOUNT to ID), core.sent)
        assertEquals(emptyList<Long>(), core.declined)
        assertNull(receiptOffer(detail(asked), vm.answered.value))
    }

    @Test
    fun dontSendCallsTheCoreOnceAndHidesTheBanner() {
        val vm = ReadReceiptViewModel(core)
        vm.decline(ID, ACCOUNT)
        vm.decline(ID, ACCOUNT)
        vm.send(ID, ACCOUNT)
        assertEquals(listOf(ID), core.declined)
        assertEquals(emptyList<Pair<Long, Long>>(), core.sent)
        assertNull(receiptOffer(detail(asked), vm.answered.value))
    }

    /** #2572: each answer the core took is confirmed once; a second tap, or one not asked any more, says nothing. */
    @Test
    fun anAnswerIsConfirmedOnceAndOnlyWhenTheCoreTookIt() =
        runTest(UnconfinedTestDispatcher()) {
            val vm = ReadReceiptViewModel(core)
            val answers = mutableListOf<ReceiptAnswered>()
            backgroundScope.launch { vm.answers.collect { answers += it } }
            vm.send(ID, ACCOUNT)
            vm.send(ID, ACCOUNT)
            assertEquals(listOf(ReceiptAnswered(sent = true)), answers)

            vm.decline(ID + 1, ACCOUNT)
            vm.decline(ID + 1, ACCOUNT)
            assertEquals(listOf(ReceiptAnswered(sent = true), ReceiptAnswered(sent = false)), answers)

            core.failure = ReceiptFailure.NotAsked()
            vm.send(ID + 2, ACCOUNT)
            core.failure = ReceiptFailure.NotFound()
            vm.send(ID + 3, ACCOUNT)
            core.failure = ReceiptFailure.Storage()
            vm.decline(ID + 4, ACCOUNT)
            assertEquals(2, answers.size)
        }

    @Test
    fun aSecondTapWhileTheFirstIsQueuedSendsNothingMore() =
        runTest(UnconfinedTestDispatcher()) {
            val vm = ReadReceiptViewModel(core)
            val gate = CompletableDeferred<Unit>().also { core.gate = it }
            vm.send(ID, ACCOUNT)
            assertTrue(ID in vm.waiting.value)
            vm.send(ID, ACCOUNT)
            vm.decline(ID, ACCOUNT)
            gate.complete(Unit)
            assertEquals(listOf(ACCOUNT to ID), core.sent)
            assertEquals(emptyList<Long>(), core.declined)
            assertEquals(emptySet<Long>(), vm.waiting.value)
            assertNull(receiptOffer(detail(asked), vm.answered.value))
        }

    @Test
    fun notAskedAnyMoreHidesTheBannerWithoutAnError() =
        runTest(UnconfinedTestDispatcher()) {
            val vm = ReadReceiptViewModel(core)
            val failures = mutableListOf<Unit>()
            backgroundScope.launch { vm.failures.collect { failures += it } }
            // Answered on another device, or the setting changed: the core sent nothing (#264).
            core.failure = ReceiptFailure.NotAsked()
            vm.send(ID, ACCOUNT)
            assertNull(receiptOffer(detail(asked), vm.answered.value))
            assertEquals(emptyList<Unit>(), failures)
        }

    @Test
    fun aStorageFailureKeepsTheBannerSaysSoAndCanBeTriedAgain() =
        runTest(UnconfinedTestDispatcher()) {
            val vm = ReadReceiptViewModel(core)
            val failures = mutableListOf<Unit>()
            backgroundScope.launch { vm.failures.collect { failures += it } }
            core.failure = ReceiptFailure.Storage()
            vm.send(ID, ACCOUNT)
            assertEquals(asked, receiptOffer(detail(asked), vm.answered.value))
            assertEquals(emptySet<Long>(), vm.waiting.value)
            assertEquals(1, failures.size)

            // Anything else, such as a UniFFI internal error, is the same: never a crash (AGENTS.md §3).
            core.failure = IllegalStateException("internal")
            vm.decline(ID, ACCOUNT)
            assertEquals(asked, receiptOffer(detail(asked), vm.answered.value))
            assertEquals(2, failures.size)

            core.failure = null
            vm.send(ID, ACCOUNT)
            assertEquals(listOf(ACCOUNT to ID, ACCOUNT to ID), core.sent)
            assertNull(receiptOffer(detail(asked), vm.answered.value))
        }
}
