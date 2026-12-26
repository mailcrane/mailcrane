package app.mailcrane.ui.compose

import app.mailcrane.core.ComposeAttachment
import app.mailcrane.core.ReplyFailure
import app.mailcrane.core.ReplyKind
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.ui.ViewModelsUnderTest
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/** "Forgot the attachment?" at Send and Schedule (#3019). The core decides; these check what compose does with it. */
@OptIn(ExperimentalCoroutinesApi::class)
class ComposeForgotAttachmentTest {
    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    /** Every view model a test made: `@After` clears them before `resetMain()`, so none outlives its test (#2026). */
    private val views = ViewModelsUnderTest()

    @After
    fun tearDown() {
        try {
            views.clear()
        } finally {
            Dispatchers.resetMain()
        }
    }

    /** A core that says the text forgot its file whenever the body says "attached" and nothing is attached. */
    private fun core() =
        ComposeViewModelTest.FakeCore().apply {
            forgot = { "attached" in it.bodyText && it.attachments.isEmpty() }
        }

    private fun written(
        core: ComposeViewModelTest.FakeCore,
        settings: FakeAppSettings = FakeAppSettings(),
        body: String = "Hi, I attached the report.",
    ) = views.make(ComposeViewModel::class) { ComposeViewModel(core, settings) }.apply {
        start(1)
        onRecipientInput(app.mailcrane.core.RecipientField.TO, "bob@example.net,")
        onSubjectChange("Report")
        onBodyChange(body)
    }

    @Test
    fun aMentionWithNoFileAsksAndSendsNothing() {
        val core = core()
        val vm = written(core)
        vm.send()
        assertEquals(ForgotAttachmentPrompt(sendAt = null), vm.state.value.forgotAttachment)
        assertEquals(0, core.sentCount)
        assertNull(vm.state.value.result)
    }

    @Test
    fun sendAnywaySendsAndDoesNotAskAgainForTheSameText() {
        val core = core()
        val vm = written(core)
        vm.send()
        vm.sendWithoutAttachment()
        assertNull(vm.state.value.forgotAttachment)
        assertEquals(1, core.sentCount)
        assertEquals("Hi, I attached the report.", core.sent?.bodyText)
        assertEquals("asked once", 1, core.forgotAsked.size)
    }

    @Test
    fun addAttachmentSendsNothingAndAFileThenSendsWithoutAsking() {
        val core = core()
        val vm = written(core)
        vm.send()
        // "Add attachment": the screen closes the question and opens the picker.
        vm.cancelForgotAttachment()
        assertNull(vm.state.value.forgotAttachment)
        assertEquals(0, core.sentCount)
        val report = ComposeAttachment("report.pdf", "application/pdf", byteArrayOf(1))
        vm.addAttachments(PickedFiles(listOf(report), emptyList()))
        vm.send()
        assertEquals(1, core.sentCount)
        assertNull(vm.state.value.forgotAttachment)
    }

    @Test
    fun theSettingOffNeverAsks() {
        val core = core()
        val vm = written(core, FakeAppSettings(attachmentReminder = false))
        vm.send()
        assertNull(vm.state.value.forgotAttachment)
        assertEquals(1, core.sentCount)
    }

    @Test
    fun noMentionSendsAtOnce() {
        val core = core()
        val vm = written(core, body = "See you at noon.")
        vm.send()
        assertNull(vm.state.value.forgotAttachment)
        assertEquals(1, core.sentCount)
    }

    @Test
    fun scheduleAsksTooAndSendAnywaySchedules() {
        val core = core()
        val vm = written(core)
        vm.schedule(1_900_000_000)
        assertEquals(ForgotAttachmentPrompt(sendAt = 1_900_000_000), vm.state.value.forgotAttachment)
        assertTrue(core.scheduled.isEmpty())
        vm.sendWithoutAttachment()
        assertEquals(1, core.scheduled.size)
        assertEquals(1_900_000_000L, core.scheduled.single().second)
    }

    @Test
    fun changedTextAsksAgain() {
        val core = core()
        val vm = written(core)
        vm.send()
        // Dismissed, then the text changes: "Send anyway" was never chosen, and it asks again.
        vm.cancelForgotAttachment()
        vm.onBodyChange("Hi, I attached the report and the slides.")
        vm.send()
        assertNotNull(vm.state.value.forgotAttachment)
        assertEquals(0, core.sentCount)
    }

    @Test
    fun aWaiverIsForThatTextOnly() {
        val core = core()
        val vm = written(core)
        core.outcome = {
            throw app.mailcrane.core.SendFailure
                .CannotConnect()
        }
        vm.send()
        vm.sendWithoutAttachment()
        assertEquals(1, core.sentCount)
        // The send failed, so the message is still on screen. The same text goes without asking...
        vm.send()
        assertNull(vm.state.value.forgotAttachment)
        assertEquals(2, core.sentCount)
        // ...an edited one asks again.
        vm.onBodyChange("Hi, I attached the report, now really.")
        vm.send()
        assertNotNull(vm.state.value.forgotAttachment)
        assertEquals(2, core.sentCount)
    }

    @Test
    fun aCheckThatFailsNeverStopsTheSend() {
        val core = core().apply { forgot = { error("database gone") } }
        val vm = written(core)
        vm.send()
        assertNull(vm.state.value.forgotAttachment)
        assertEquals(1, core.sentCount)
    }

    @Test
    fun sendAndScheduleAreOffWhileTheCheckRuns() {
        val gate = CompletableDeferred<Unit>()
        val core =
            core().apply {
                forgot = { false }
                forgotGate = gate
            }
        val vm = written(core)
        vm.send()
        assertTrue(vm.state.value.checkingAttachment)
        assertFalse(vm.state.value.canSend)
        // A Schedule tap meanwhile isn't taken as a second request.
        vm.schedule(1_900_000_000_000)
        assertEquals("asked once", 1, core.forgotAsked.size)
        gate.complete(Unit)
        assertFalse(vm.state.value.checkingAttachment)
        assertEquals(1, core.sentCount)
    }

    @Test
    fun aMessageThatReplacesTheCheckedOneIsNotSentByItsCheck() {
        // #3019 review: Send on message A starts its check; a share arrives meanwhile and fills compose with B.
        // A's check ends with nothing forgotten, and must not send B, which nobody asked to send.
        val gate = CompletableDeferred<Unit>()
        val core =
            core().apply {
                forgot = { false }
                forgotGate = gate
            }
        val vm = written(core)
        vm.send()
        assertTrue(vm.state.value.checkingAttachment)
        vm.start(1, prefill = ComposePrefill(to = "carol@example.org", subject = "Shared"))
        assertFalse(vm.state.value.checkingAttachment)
        gate.complete(Unit)
        assertEquals(0, core.sentCount)
        assertNull(vm.state.value.forgotAttachment)
        assertFalse(vm.state.value.checkingAttachment)
    }

    @Test
    fun aReplyThatFailsToLoadDoesNotLetTheOldCheckSend() {
        // #3019 self-review: the reply's load fails, so nothing bumps the round; starting it must still end A's check.
        val gate = CompletableDeferred<Unit>()
        val core =
            core().apply {
                forgot = { false }
                forgotGate = gate
                replyFailure = ReplyFailure.BodyNotDownloaded()
            }
        val vm = written(core)
        vm.send()
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "x"))
        assertEquals(ComposeError.REPLY_UNAVAILABLE, vm.state.value.error)
        assertFalse(vm.state.value.checkingAttachment)
        gate.complete(Unit)
        assertEquals(0, core.sentCount)
    }

    @Test
    fun sendOnTheReplacingMessageIsTakenWhileTheOldCheckRuns() {
        // #3019 review: A's check is still held when B's Send is tapped. B gets its own check and is sent once; A's
        // check, ending after, does nothing.
        val gate = CompletableDeferred<Unit>()
        val core =
            core().apply {
                forgot = { false }
                forgotGate = gate
            }
        val vm = written(core)
        vm.send()
        vm.start(1, prefill = ComposePrefill(to = "carol@example.org", subject = "Shared"))
        vm.onBodyChange("Hello Carol")
        vm.send()
        assertTrue("B's check runs", vm.state.value.checkingAttachment)
        assertEquals(2, core.forgotAsked.size)
        gate.complete(Unit)
        assertEquals(1, core.sentCount)
        assertEquals("Shared", core.sent?.subject)
    }

    @Test
    fun discardWhileTheCheckRunsSendsNothing() {
        val gate = CompletableDeferred<Unit>()
        val core =
            core().apply {
                forgot = { false }
                forgotGate = gate
            }
        val vm = written(core)
        vm.send()
        vm.requestDiscard()
        gate.complete(Unit)
        assertEquals(0, core.sentCount)
        assertFalse(vm.state.value.checkingAttachment)
        assertNull(vm.state.value.forgotAttachment)
    }
}
