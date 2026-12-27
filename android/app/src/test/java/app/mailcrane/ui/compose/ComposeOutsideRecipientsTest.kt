package app.mailcrane.ui.compose

import app.mailcrane.core.AccountSummary
import app.mailcrane.core.RecipientField
import app.mailcrane.core.ReplyKind
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.ui.ViewModelsUnderTest
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** The outside-recipient note (#3020) and the question before a Reply all to many people. */
@OptIn(ExperimentalCoroutinesApi::class)
class ComposeOutsideRecipientsTest {
    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    private val views = ViewModelsUnderTest()

    @After
    fun tearDown() {
        try {
            views.clear()
        } finally {
            Dispatchers.resetMain()
        }
    }

    private fun core() =
        ComposeViewModelTest
            .FakeCore(
                accounts =
                    listOf(
                        AccountSummary(1, "ann@corp.example", "Ann"),
                        AccountSummary(2, "ann@gmail.example", "Ann"),
                    ),
            ).apply { ownDomains = mapOf(1L to listOf("corp.example")) }

    private fun compose(core: ComposeViewModelTest.FakeCore) =
        views.make(ComposeViewModel::class) { ComposeViewModel(core, FakeAppSettings()) }.apply { start(1) }

    @Test
    fun toAndCcOutsideAreNotedOnceAndBccNever() {
        val core = core()
        val vm = compose(core)
        vm.onRecipientInput(RecipientField.TO, "bob@corp.example,eve@other.example,")
        vm.showCcBcc()
        vm.onRecipientInput(RecipientField.CC, "x@sales.corp.example,EVE@other.example,zed@notcorp.example,")
        vm.onRecipientInput(RecipientField.BCC, "hidden@far.example,")
        assertEquals(listOf("eve@other.example", "zed@notcorp.example"), vm.state.value.outsideRecipients)
        assertEquals(listOf("corp.example"), vm.state.value.outsideOf)
        assertTrue("eve@other.example" in vm.state.value.outsideSet)
    }

    @Test
    fun removingTheLastOutsideChipClearsTheNote() {
        val vm = compose(core())
        vm.onRecipientInput(RecipientField.TO, "eve@other.example,")
        assertEquals(listOf("eve@other.example"), vm.state.value.outsideRecipients)
        vm.removeRecipient(RecipientField.TO, 0)
        assertEquals(emptyList<String>(), vm.state.value.outsideRecipients)
    }

    @Test
    fun changingFromChecksAgainWithThatAccountsList() {
        val core = core()
        val vm = compose(core)
        vm.onRecipientInput(RecipientField.TO, "eve@other.example,")
        assertEquals(listOf("eve@other.example"), vm.state.value.outsideRecipients)
        // A free-mail account has no own domains by default: no note.
        vm.onFromChange(2)
        assertEquals(emptyList<String>(), vm.state.value.outsideRecipients)
        vm.onFromChange(1)
        assertEquals(listOf("eve@other.example"), vm.state.value.outsideRecipients)
        assertEquals("each account's list read once", listOf(1L, 2L), core.ownDomainsRead.distinct())
        assertEquals(core.ownDomainsRead.distinct(), core.ownDomainsRead)
    }

    @Test
    fun theNextMessageReadsTheOwnDomainsAgain() {
        val core = core()
        val vm = compose(core)
        vm.onRecipientInput(RecipientField.TO, "eve@other.example,")
        assertEquals(listOf("eve@other.example"), vm.state.value.outsideRecipients)
        // Settings adds other.example while this view model lives on: the next message must see it.
        core.ownDomains = mapOf(1L to listOf("corp.example", "other.example"))
        vm.reset()
        vm.start(1)
        vm.onRecipientInput(RecipientField.TO, "eve@other.example,")
        assertEquals(emptyList<String>(), vm.state.value.outsideRecipients)
        assertEquals(listOf(1L, 1L), core.ownDomainsRead)
    }

    @Test
    fun replyAllUnderTheThresholdOpensAtOnce() {
        val core = core().apply { replyAllCount = null }
        val vm = views.make(ReplyAllConfirmViewModel::class) { ReplyAllConfirmViewModel(core) }
        val request = ReplyRequest(messageId = 7, kind = ReplyKind.REPLY_ALL, quoteHeader = "")
        vm.request(request)
        assertNull(vm.asking.value)
        assertEquals(request, vm.open.value)
        vm.opened()
        assertNull(vm.open.value)
    }

    @Test
    fun replyAllAtTheThresholdAsksAndSenderOnlyRepliesToTheSender() {
        val core = core().apply { replyAllCount = 14 }
        val vm = views.make(ReplyAllConfirmViewModel::class) { ReplyAllConfirmViewModel(core) }
        val request = ReplyRequest(messageId = 7, kind = ReplyKind.REPLY_ALL, quoteHeader = "")
        vm.request(request)
        assertEquals(ReplyAllAsk(request, 14), vm.asking.value)
        assertNull("nothing opens while asking", vm.open.value)
        vm.senderOnly()
        assertNull(vm.asking.value)
        assertEquals(request.copy(kind = ReplyKind.REPLY), vm.open.value)
    }

    @Test
    fun replyAllAskedThenConfirmedOpensTheReplyAllAndCancelOpensNothing() {
        val core = core().apply { replyAllCount = 12 }
        val vm = views.make(ReplyAllConfirmViewModel::class) { ReplyAllConfirmViewModel(core) }
        val request = ReplyRequest(messageId = 7, kind = ReplyKind.REPLY_ALL, quoteHeader = "")
        vm.request(request)
        vm.replyAll()
        assertEquals(request, vm.open.value)
        vm.opened()
        vm.request(request)
        vm.cancel()
        assertNull(vm.asking.value)
        assertNull(vm.open.value)
    }

    /** #3130 review: a Reply chosen while a Reply all is still counted wins; the late count asks nothing. */
    @Test
    fun aLateCountAfterAnotherReplyAsksNothing() {
        val core = core().apply { replyAllCount = 14 }
        val gate = CompletableDeferred<Unit>()
        core.replyAllGate = gate
        val vm = views.make(ReplyAllConfirmViewModel::class) { ReplyAllConfirmViewModel(core) }
        val all = ReplyRequest(messageId = 7, kind = ReplyKind.REPLY_ALL, quoteHeader = "")
        vm.request(all)
        val reply = all.copy(kind = ReplyKind.REPLY)
        vm.request(reply)
        assertEquals(reply, vm.open.value)
        vm.opened()
        gate.complete(Unit)
        assertNull("no question over the reply", vm.asking.value)
        assertNull(vm.open.value)
    }

    /** A double tap on Reply all asks once, for the newest tap. */
    @Test
    fun aDoubleTapAsksOnce() {
        val core = core().apply { replyAllCount = 14 }
        val gate = CompletableDeferred<Unit>()
        core.replyAllGate = gate
        val vm = views.make(ReplyAllConfirmViewModel::class) { ReplyAllConfirmViewModel(core) }
        val first = ReplyRequest(messageId = 7, kind = ReplyKind.REPLY_ALL, quoteHeader = "")
        val second = first.copy(messageId = 8)
        vm.request(first)
        vm.request(second)
        val asked = mutableListOf<ReplyAllAsk?>()
        val seen =
            CoroutineScope(Dispatchers.Main).launch {
                vm.asking.collect { asked += it }
            }
        gate.complete(Unit)
        seen.cancel()
        assertEquals(listOf(null, ReplyAllAsk(second, 14)), asked)
    }

    @Test
    fun aPlainReplyIsNeverCounted() {
        val core = core().apply { replyAllCount = 50 }
        val vm = views.make(ReplyAllConfirmViewModel::class) { ReplyAllConfirmViewModel(core) }
        val request = ReplyRequest(messageId = 7, kind = ReplyKind.REPLY, quoteHeader = "")
        vm.request(request)
        assertNull(vm.asking.value)
        assertEquals(request, vm.open.value)
    }
}
