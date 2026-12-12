package app.mailcrane.ui

import android.app.Application
import androidx.compose.material3.SnackbarHostState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.createComposeRule
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Undo send in MailHome (#1113): a second send's result, from compose or an unsubscribe email, replaces the
 * Undo on screen without losing an Undo tapped on the first, and the second keeps its own Undo.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class UndoSendOffersTest {
    @get:Rule
    val compose = createComposeRule()

    private val snackbar = SnackbarHostState()
    private val offer = mutableStateOf<PendingSend?>(null)
    private var undoable by offer
    private val notesHolder = mutableStateOf<List<String>>(emptyList())
    private var notes by notesHolder
    private val undone = mutableListOf<Long>()

    private val first = PendingSend(outboxId = 1, seconds = 10, sentAt = 0)
    private val second = PendingSend(outboxId = 2, seconds = 10, sentAt = 0)

    private val showing: String? get() = snackbar.currentSnackbarData?.visuals?.message

    // With the clock stopped nothing recomposes by itself: a changed offer takes a few frames (recomposition, then
    // snapshotFlow, then the snackbar) to show. Ten frames (160 ms, far inside each 10 s offer) leave room for a
    // step more than today's Compose takes, so the test doesn't hang on its exact count (#1130 self-review).
    private fun frame() {
        repeat(10) {
            compose.mainClock.advanceTimeByFrame()
            compose.waitForIdle()
        }
    }

    @Before
    fun show() {
        // The clock stands still: each Undo stays on screen until it is tapped or replaced.
        compose.mainClock.autoAdvance = false
        compose.setContent {
            UndoSendOffers(
                offer = offer,
                snackbar = snackbar,
                notes = notesHolder,
                message = "Sending",
                actionLabel = "Undo",
                onUndo = { undone += it.outboxId },
                now = { 0 },
            )
        }
    }

    @Test
    fun anUndoTappedAsASecondSendArrivesStillUndoesTheFirst() {
        compose.runOnIdle { undoable = first }
        frame()
        compose.runOnIdle { assertEquals("Sending", showing) }
        // The tap and the second send's result in the same frame.
        compose.runOnIdle {
            snackbar.currentSnackbarData!!.performAction()
            undoable = second
        }
        frame()
        compose.runOnIdle {
            assertEquals("the tapped Undo still runs", listOf(1L), undone)
            assertEquals("and the second send's Undo shows", "Sending", showing)
            assertEquals(second, undoable)
        }
        // The second keeps its own Undo.
        compose.runOnIdle { snackbar.currentSnackbarData!!.performAction() }
        frame()
        compose.runOnIdle {
            assertEquals(listOf(1L, 2L), undone)
            assertNull(showing)
            assertNull(undoable)
        }
    }

    /** #263: a calendar invite's answer names itself on the snackbar, not "Sending". */
    @Test
    fun anInviteAnswersUndoSaysWhichAnswer() {
        compose.runOnIdle { undoable = PendingSend(9, 10, 0, text = "Accepted: Team sync", inviteMessageId = 42) }
        frame()
        compose.runOnIdle { assertEquals("Accepted: Team sync", showing) }
        compose.runOnIdle { snackbar.currentSnackbarData!!.performAction() }
        frame()
        compose.runOnIdle { assertEquals(listOf(9L), undone) }
    }

    @Test
    fun aSecondSendReplacesTheFirstsUndoWhichThenJustGoes() {
        compose.runOnIdle { undoable = first }
        frame()
        compose.runOnIdle { undoable = second }
        frame()
        compose.runOnIdle { snackbar.currentSnackbarData!!.performAction() }
        frame()
        compose.runOnIdle {
            assertEquals("Undo takes back the newest send, never the replaced one", listOf(2L), undone)
            assertNull(undoable)
        }
    }

    /** #1130 review: what became of an Undo tapped over Compose shows on this snackbar, then is cleared. */
    @Test
    fun aNoteShowsOverComposeAndIsCleared() {
        compose.runOnIdle { notes = listOf("Unsent message kept in Drafts") }
        frame()
        compose.runOnIdle { assertEquals("Unsent message kept in Drafts", showing) }
        compose.runOnIdle { snackbar.currentSnackbarData!!.dismiss() }
        frame()
        compose.runOnIdle {
            assertNull(showing)
            assertEquals("shown once", emptyList<String>(), notes)
        }
    }

    /** #1130 self-review: a note never takes a new send's Undo time; it gives way, then comes back. */
    @Test
    fun aNoteGivesWayToANewUndoAndComesBackAfter() {
        compose.runOnIdle { notes = listOf("Unsent message kept in Drafts") }
        frame()
        compose.runOnIdle { undoable = first }
        frame()
        compose.runOnIdle {
            assertEquals("the Undo shows at once", "Sending", showing)
            assertEquals("the note waits", listOf("Unsent message kept in Drafts"), notes)
        }
        compose.runOnIdle { snackbar.currentSnackbarData!!.dismiss() }
        frame()
        compose.runOnIdle { assertEquals("then the note shows", "Unsent message kept in Drafts", showing) }
    }

    /** #1130 self-review: a second note doesn't replace one not yet seen; they show in turn. */
    @Test
    fun twoNotesShowInTurn() {
        compose.runOnIdle { undoable = first }
        frame()
        compose.runOnIdle { notes = notes + "Too late to undo" + "Unsent message kept in Drafts" }
        frame()
        compose.runOnIdle { snackbar.currentSnackbarData!!.dismiss() }
        frame()
        compose.runOnIdle { assertEquals("Too late to undo", showing) }
        compose.runOnIdle { snackbar.currentSnackbarData!!.dismiss() }
        frame()
        compose.runOnIdle { assertEquals("Unsent message kept in Drafts", showing) }
    }

    /** #1130 self-review: the same note twice (two Undos both too late) shows twice. */
    @Test
    fun theSameNoteTwiceShowsTwice() {
        compose.runOnIdle { notes = listOf("Too late to undo", "Too late to undo") }
        frame()
        compose.runOnIdle { snackbar.currentSnackbarData!!.dismiss() }
        frame()
        compose.runOnIdle {
            assertEquals("Too late to undo", showing)
            assertEquals(listOf("Too late to undo"), notes)
        }
        compose.runOnIdle { snackbar.currentSnackbarData!!.dismiss() }
        frame()
        compose.runOnIdle { assertEquals(emptyList<String>(), notes) }
    }
}
