package app.mailcrane.ui

import android.app.Application
import android.view.ViewGroup
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.lifecycle.viewmodel.compose.viewModel
import app.mailcrane.core.ComposeDraft
import app.mailcrane.core.Priority
import app.mailcrane.ui.compose.FakeUndoCore
import app.mailcrane.ui.compose.UndoSendViewModel
import kotlinx.coroutines.CompletableDeferred
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Undo send around a rotation (#1135): a result that comes after it reaches the new screen, and an Undo tapped in the
 * rotation's frame still takes the message back, once. The Undo wiring is MailHome's, around a stand-in for Compose.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class UndoSendRotationTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private val waiting =
        ComposeDraft(1, listOf("bob@example.net"), emptyList(), emptyList(), "Oops", "Body", priority = Priority.NORMAL)
    private var core = FakeUndoCore(waiting, newDraftId = 42)

    /** The account whose MailHome is on screen; every account's shares one UndoSendViewModel (#1147 review). */
    private var account by mutableStateOf(1L)

    // One lambda for every setContent, as an activity's onCreate gives on each creation: the view model and saved
    // state are found again by the call site's key, which another lambda would change (PageViewModelsTest).
    private val content: @Composable () -> Unit = { Home() }

    /** MailHome's Undo send, with "Draft <id>" standing for Compose opened on that draft. */
    @Composable
    private fun Home() {
        val undoer: UndoSendViewModel = viewModel { UndoSendViewModel(core) }
        // The send waiting, as MailHome holds it: saved, so a rotation keeps an offer not yet handled.
        val offer =
            rememberSaveable { mutableStateOf<PendingSend?>(PendingSend(outboxId = 7, seconds = 10, sentAt = 0)) }
        val notes = rememberSaveable { mutableStateOf<List<String>>(emptyList()) }
        var opened by rememberSaveable { mutableStateOf<Long?>(null) }
        val snackbar = remember { SnackbarHostState() }
        UndoSendOffers(
            offer = offer,
            snackbar = snackbar,
            notes = notes,
            message = "Sending",
            actionLabel = "Undo",
            onUndo = { undoer.undo(it.outboxId, account) },
            now = { 0 },
        )
        UndoSendResults(
            undoer = undoer,
            accountId = account,
            onDraft = { opened = it },
            onTooLate = { notes.value += "Too late" },
            onFailed = { notes.value += "Failed" },
        )
        Column {
            opened?.let { Text("Draft $it") }
            UndoSendSnackbarHost(snackbar = snackbar, offer = offer, onUndo = { undoer.undo(it.outboxId, account) })
        }
    }

    private fun start() {
        compose.activity.setContent(content = content)
        compose.waitForIdle()
        compose.onNodeWithText("Sending").assertExists()
    }

    private fun rotate() {
        compose.activityRule.scenario.recreate()
        compose.activityRule.scenario.onActivity { it.setContent(content = content) }
        compose.waitForIdle()
    }

    @Test
    fun anUndoStillRunningAtARotationOpensItsDraftOnTheNewScreen() {
        val gate = CompletableDeferred<ComposeDraft?>()
        core = FakeUndoCore(waiting, newDraftId = 42, gate = gate)
        start()
        compose.onNodeWithText("Undo").performClick()
        compose.waitForIdle()
        assertEquals("asked, and waiting on the core", listOf(7L), core.cancelled)
        rotate()
        compose.runOnIdle { gate.complete(waiting) }
        compose.waitForIdle()
        compose.onNodeWithText("Draft 42").assertExists()
    }

    @Test
    fun anUndoStillRunningAtARotationThatCameTooLateSaysSoOnTheNewScreen() {
        val gate = CompletableDeferred<ComposeDraft?>()
        core = FakeUndoCore(waiting, gate = gate)
        start()
        compose.onNodeWithText("Undo").performClick()
        compose.waitForIdle()
        rotate()
        compose.runOnIdle { gate.complete(null) }
        compose.waitForIdle()
        compose.onNodeWithText("Too late").assertExists()
    }

    @Test
    fun anUndoTappedInTheRotationsFrameStillTakesTheMessageBackOnce() {
        // The core answers after the rotation. Removing the views below unregisters the old screen's saved state, which
        // a real rotation saves first, so a result applied there before it would be lost with it.
        val gate = CompletableDeferred<ComposeDraft?>()
        core = FakeUndoCore(waiting, newDraftId = 42, gate = gate)
        start()
        val click =
            compose
                .onNodeWithText("Undo")
                .fetchSemanticsNode()
                .config[SemanticsActions.OnClick]
                .action!!
        compose.activityRule.scenario.onActivity { activity ->
            click()
            // The rotation in the same frame: the screen goes before the snackbar's coroutine hears of the tap,
            // which a rotation's cancellation then drops.
            activity.findViewById<ViewGroup>(android.R.id.content).removeAllViews()
        }
        rotate()
        compose.runOnIdle { gate.complete(waiting) }
        compose.waitForIdle()
        assertEquals("taken back exactly once", listOf(7L), core.cancelled)
        compose.onNodeWithText("Draft 42").assertExists()
    }

    @Test
    fun anUndoResultForAnotherAccountIsNotAppliedOnItsScreen() {
        // #1147 review: send from account 1, tap Undo, switch to account 2 before the core answers.
        val gate = CompletableDeferred<ComposeDraft?>()
        core = FakeUndoCore(waiting, newDraftId = 42, gate = gate)
        start()
        compose.onNodeWithText("Undo").performClick()
        compose.waitForIdle()
        compose.runOnIdle { account = 2 }
        compose.runOnIdle { gate.complete(waiting) }
        compose.waitForIdle()
        compose.onNodeWithText("Draft 42").assertDoesNotExist()
        // Dropped, not kept for later: coming back to account 1 doesn't pop its draft open either (it's in Drafts).
        compose.runOnIdle { account = 1 }
        compose.waitForIdle()
        compose.onNodeWithText("Draft 42").assertDoesNotExist()
    }

    @Test
    fun anUndoTappedWithNoRotationRunsOnce() {
        start()
        compose.onNodeWithText("Undo").performClick()
        compose.waitForIdle()
        assertEquals("the click and the snackbar's coroutine don't both run it", listOf(7L), core.cancelled)
        compose.onNodeWithText("Draft 42").assertExists()
        compose.onNodeWithText("Undo").assertDoesNotExist()
    }

    @Test
    fun anUndoTappedBeforeARotationIsNotOfferedAgain() {
        start()
        compose.onNodeWithText("Undo").performClick()
        rotate()
        assertEquals(listOf(7L), core.cancelled)
        compose.onNodeWithText("Undo").assertDoesNotExist()
        compose.onNodeWithText("Draft 42").assertExists()
    }
}
