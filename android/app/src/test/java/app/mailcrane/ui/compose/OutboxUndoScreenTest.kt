package app.mailcrane.ui.compose

import android.app.Application
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.ui.messagelist.TestUndoClock
import app.mailcrane.ui.theme.MailcraneTheme
import kotlinx.coroutines.flow.emptyFlow
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** #1364: Delete in the Outbox takes the row away at once and offers Undo, which brings the same row back. */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which this test doesn't need.
@Config(sdk = [35], application = Application::class)
class OutboxUndoScreenTest {
    @get:Rule
    val compose = createComposeRule()

    private fun text(id: Int) = ApplicationProvider.getApplicationContext<Application>().getString(id)

    @Test
    fun deleteHidesTheRowAndUndoBringsItBack() {
        val core = FakeOutboxCore()
        val vm = OutboxViewModel(core, emptyFlow(), 1, TestUndoClock(1_000))
        compose.setContent { MailcraneTheme { OutboxScreen(accountId = 1, onEdit = {}, onBack = {}, viewModel = vm) } }
        val rows = { compose.onAllNodesWithText(text(R.string.outbox_delete)) }
        rows().assertCountEquals(2)

        rows()[1].performClick()
        compose.waitForIdle()
        rows().assertCountEquals(1)
        compose.onAllNodesWithText("Subject 2").assertCountEquals(0)
        compose.onNodeWithText(text(R.string.outbox_deleted)).assertExists()

        compose.onNodeWithText(text(R.string.undo_send_undo)).performClick()
        compose.waitForIdle()
        rows().assertCountEquals(2)
        compose.onNodeWithText("Subject 2").assertExists()
        assertEquals(listOf("undo delete 2 at null"), core.calls)
    }
}
