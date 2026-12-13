package app.mailcrane.ui.compose

import android.app.Application
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.ComposeDraft
import app.mailcrane.core.Priority
import app.mailcrane.core.RecipientField
import app.mailcrane.core.ReplyKind
import app.mailcrane.debug.DebugTools
import app.mailcrane.settings.FakeAppSettings
import app.mailcrane.ui.ViewModelsUnderTest
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.test.TestCoroutineScheduler
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The Priority choice in Compose (#264 PR 2): picked from More options, kept as an edit, and sent. */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class ComposePriorityTest {
    @get:Rule
    val compose = createComposeRule()

    @Before
    fun setUp() = Dispatchers.setMain(UnconfinedTestDispatcher())

    /** Every view model a test made: `@After` clears them before `resetMain()`, so none outlives its test (#2026). */
    private val views = ViewModelsUnderTest()

    @After
    fun tearDown() {
        // Their saves must end before Main is reset (#2003).
        try {
            views.clear()
        } finally {
            Dispatchers.resetMain()
        }
    }

    private fun viewModel(core: ComposeViewModelTest.FakeCore) =
        views.make(ComposeViewModel::class) { ComposeViewModel(core, FakeAppSettings()) }

    private val one = listOf(AccountSummary(1, "ann@example.org", "Ann"))

    @Test
    fun moreOptionsShowsThePriorityAndPicksAnother() {
        val picked = mutableListOf<Priority>()
        compose.setContent {
            MailcraneTheme {
                ComposeContent(
                    ComposeUiState(accounts = one, fromAccountId = 1, priority = Priority.NORMAL),
                    ComposeActions(onPriority = { picked += it }),
                )
            }
        }
        compose.onNodeWithContentDescription("More options").performClick()
        // The menu names the current choice, so it can be checked without opening the list.
        compose.onNodeWithText("Normal").assertExists()
        compose.onNodeWithText("Priority").performClick()
        // The list: one radio group, the current one chosen.
        compose.onNodeWithText("Normal").assertIsSelected()
        compose.onNodeWithText("High").performClick()
        assertEquals(listOf(Priority.HIGH), picked)
        // Picking closes the list.
        compose.onNodeWithText("Low").assertDoesNotExist()
    }

    @Test
    fun thePickedPriorityIsSent() {
        val core = ComposeViewModelTest.FakeCore()
        val vm = viewModel(core).apply { start(1) }
        vm.onRecipientInput(RecipientField.TO, "bob@example.net")
        vm.setPriority(Priority.HIGH)
        assertEquals(Priority.HIGH, vm.state.value.priority)
        vm.send()
        assertEquals(Priority.HIGH, core.sent?.priority)
        // The next message starts at Normal again.
        vm.reset()
        assertEquals(Priority.NORMAL, vm.state.value.priority)
    }

    @Test
    fun aPriorityChangeAloneIsAnEditThatKeepsAReplyAsADraft() {
        // #1986 closes an untouched reply with no draft; a priority picked on it is the user's change.
        val core = ComposeViewModelTest.FakeCore()
        val vm = viewModel(core)
        vm.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        vm.setPriority(Priority.LOW)
        assertTrue(vm.state.value.edited)
        vm.requestClose()
        assertEquals(ComposeResult.SavedDraft, vm.state.value.result)
        assertEquals(
            Priority.LOW,
            core.drafts.values
                .single()
                .priority,
        )
        // Set back, it is no change at all.
        val again = viewModel(ComposeViewModelTest.FakeCore())
        again.start(1, ReplyRequest(42, ReplyKind.REPLY, "Ana wrote:"))
        again.setPriority(Priority.HIGH)
        again.setPriority(Priority.NORMAL)
        assertTrue(!again.state.value.edited)
    }

    @Test
    fun aPriorityPickedWhileADraftLoadsIsIgnoredAndTheDraftsOwnIsKept() {
        // The load overwrites the whole form (#435): a pick before it lands would be lost without notice.
        val scheduler = TestCoroutineScheduler()
        Dispatchers.setMain(UnconfinedTestDispatcher(scheduler))
        val core = ComposeViewModelTest.FakeCore()
        core.drafts[50] =
            ComposeDraft(
                1,
                listOf("bob@example.net"),
                emptyList(),
                emptyList(),
                "Held",
                "Body",
                priority = Priority.LOW,
            )
        val hold =
            object : DebugTools {
                override val available = true

                override suspend fun loadFixtures() = 0

                override val composeLoadHold = MutableStateFlow(1_000L)
            }
        val vm =
            views.make(ComposeViewModel::class) {
                ComposeViewModel(core, FakeAppSettings(), debugTools = hold)
            }
        vm.start(1, draft = DraftRequest(draftId = 50))
        assertTrue(vm.state.value.loadingContent)
        vm.setPriority(Priority.HIGH)
        assertEquals(Priority.NORMAL, vm.state.value.priority)
        scheduler.advanceTimeBy(1_100)
        scheduler.runCurrent()
        assertEquals(Priority.LOW, vm.state.value.priority)
    }

    @Test
    fun aPrefillStartsAtNormalWhateverWasPickedBefore() {
        val vm = viewModel(ComposeViewModelTest.FakeCore()).apply { start(1) }
        vm.setPriority(Priority.HIGH)
        vm.start(1, prefill = ComposePrefill(to = "bob@example.net", subject = "Hello"))
        assertEquals(Priority.NORMAL, vm.state.value.priority)
    }
}
