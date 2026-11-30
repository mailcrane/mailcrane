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
    private var undoable by mutableStateOf<PendingSend?>(null)
    private val undone = mutableListOf<Long>()

    private val first = PendingSend(outboxId = 1, seconds = 10, sentAt = 0)
    private val second = PendingSend(outboxId = 2, seconds = 10, sentAt = 0)

    private val showing: String? get() = snackbar.currentSnackbarData?.visuals?.message

    @Before
    fun show() {
        // The clock stands still: each Undo stays on screen until it is tapped or replaced.
        compose.mainClock.autoAdvance = false
        compose.setContent {
            UndoSendOffers(
                undoable = undoable,
                snackbar = snackbar,
                message = "Sending",
                actionLabel = "Undo",
                onUndo = { undone += it.outboxId },
                onDone = { if (undoable == it) undoable = null },
                now = { 0 },
            )
        }
    }

    @Test
    fun anUndoTappedAsASecondSendArrivesStillUndoesTheFirst() {
        compose.runOnIdle { undoable = first }
        compose.waitForIdle()
        compose.runOnIdle { assertEquals("Sending", showing) }
        // The tap and the second send's result in the same frame.
        compose.runOnIdle {
            snackbar.currentSnackbarData!!.performAction()
            undoable = second
        }
        compose.waitForIdle()
        compose.runOnIdle {
            assertEquals("the tapped Undo still runs", listOf(1L), undone)
            assertEquals("and the second send's Undo shows", "Sending", showing)
            assertEquals(second, undoable)
        }
        // The second keeps its own Undo.
        compose.runOnIdle { snackbar.currentSnackbarData!!.performAction() }
        compose.waitForIdle()
        compose.runOnIdle {
            assertEquals(listOf(1L, 2L), undone)
            assertNull(showing)
            assertNull(undoable)
        }
    }

    @Test
    fun aSecondSendReplacesTheFirstsUndoWhichThenJustGoes() {
        compose.runOnIdle { undoable = first }
        compose.waitForIdle()
        compose.runOnIdle { undoable = second }
        compose.waitForIdle()
        compose.runOnIdle { snackbar.currentSnackbarData!!.performAction() }
        compose.waitForIdle()
        compose.runOnIdle {
            assertEquals("Undo takes back the newest send, never the replaced one", listOf(2L), undone)
            assertNull(undoable)
        }
    }
}
