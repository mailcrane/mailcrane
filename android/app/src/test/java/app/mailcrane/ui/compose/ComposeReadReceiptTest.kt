package app.mailcrane.ui.compose

import android.app.Application
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.ComposeDraft
import app.mailcrane.core.Priority
import app.mailcrane.core.RecipientField
import app.mailcrane.core.ReplyKind
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.ui.ViewModelsUnderTest
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** "Request read receipt" in Compose (#264): turned on in More options, kept as an edit, saved and sent. */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class ComposeReadReceiptTest {
    @get:Rule
    val compose = createComposeRule()

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    private val made = ViewModelsUnderTest()

    @After
    fun tearDown() {
        // Their saves must end before Main is reset (#2003).
        made.clear()
        Dispatchers.resetMain()
    }

    private fun viewModel(core: ComposeViewModelTest.FakeCore) =
        made.make(ComposeViewModel::class) { ComposeViewModel(core, FakeAppSettings()) }

    private val one = listOf(AccountSummary(1, "ann@example.org", "Ann"))

    @Test
    fun moreOptionsShowsTheCheckBoxAndTurnsItOn() {
        val asked = mutableListOf<Boolean>()
        compose.setContent {
            MailcraneTheme {
                ComposeContent(
                    ComposeUiState(accounts = one, fromAccountId = 1),
                    ComposeActions(onRequestReadReceipt = { asked += it }),
                )
            }
        }
        compose.onNodeWithContentDescription("More options").performClick()
        compose.onNodeWithTag(COMPOSE_REQUEST_RECEIPT).assertIsOff()
        compose.onNodeWithText("Request read receipt").performClick()
        assertEquals(listOf(true), asked)
    }

    @Test
    fun theItemShowsItIsOn() {
        val asked = mutableListOf<Boolean>()
        compose.setContent {
            MailcraneTheme {
                ComposeContent(
                    ComposeUiState(accounts = one, fromAccountId = 1, requestReadReceipt = true),
                    ComposeActions(onRequestReadReceipt = { asked += it }),
                )
            }
        }
        compose.onNodeWithContentDescription("More options").performClick()
        compose.onNodeWithTag(COMPOSE_REQUEST_RECEIPT).assertIsOn().performClick()
        assertEquals(listOf(false), asked)
    }

    @Test
    fun theRequestIsSentAndTheNextMessageStartsWithout() {
        val core = ComposeViewModelTest.FakeCore()
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.setRequestReadReceipt(true)
        assertTrue(vm.state.value.requestReadReceipt)
        vm.send()
        assertEquals(true, core.sent?.requestReadReceipt)
        vm.reset()
        assertFalse(vm.state.value.requestReadReceipt)
    }

    @Test
    fun withoutItNoneIsAskedFor() {
        val core = ComposeViewModelTest.FakeCore()
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.send()
        assertEquals(false, core.sent?.requestReadReceipt)
    }

    @Test
    fun turningItOnIsAnEditThatKeepsAReplyAsADraft() {
        // A reply never inherits the original's request; turning it on is the user's change (#1986).
        val core = ComposeViewModelTest.FakeCore()
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        assertFalse(vm.state.value.requestReadReceipt)
        vm.setRequestReadReceipt(true)
        assertTrue(vm.state.value.edited)
        vm.requestClose()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        val saved = core.drafts.values.single()
        assertTrue(saved.requestReadReceipt)
    }

    @Test
    fun aDraftsRequestComesBackAndIsSavedAgain() {
        // Back from Undo send, or saved earlier: the request stays with the draft.
        val core = ComposeViewModelTest.FakeCore()
        core.drafts[50] =
            ComposeDraft(
                1,
                listOf("bob@example.net"),
                emptyList(),
                emptyList(),
                "Minutes",
                "Body",
                priority = Priority.NORMAL,
                requestReadReceipt = true,
            )
        val vm = viewModel(core).apply { start(1, draft = DraftRequest(draftId = 50)) }
        assertTrue(vm.state.value.requestReadReceipt)
        vm.onBodyChange("Body, and more")
        vm.requestClose()
        assertTrue(core.drafts.getValue(50).requestReadReceipt)
    }

    @Test
    fun aPrefillStartsWithoutWhateverWasPickedBefore() {
        val vm = viewModel(ComposeViewModelTest.FakeCore()).apply { start(1) }
        vm.setRequestReadReceipt(true)
        vm.start(1, prefill = ComposePrefill(to = "bob@example.net", subject = "Hello"))
        assertFalse(vm.state.value.requestReadReceipt)
    }
}
