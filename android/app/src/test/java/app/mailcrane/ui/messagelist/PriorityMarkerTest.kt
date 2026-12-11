package app.mailcrane.ui.messagelist

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.core.ThreadSummary
import app.mailcrane.ui.message.Headers
import app.mailcrane.ui.message.MESSAGE_PRIORITY
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.time.ZoneId
import java.time.ZonedDateTime
import java.util.Locale

/**
 * The sender's High priority (#264 PR 2): an icon on the list row, the thread row and the reader's header, named for
 * TalkBack (P8). Normal and Low show nothing: the marker is modest, and Low isn't worth a mark at all.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class PriorityMarkerTest {
    @get:Rule
    val compose = createComposeRule()

    private val resources = ApplicationProvider.getApplicationContext<Application>().resources
    private val now = ZonedDateTime.of(2026, 12, 11, 12, 0, 0, 0, ZoneId.of("Europe/London"))

    private val message =
        MessageSummary(
            priority = Priority.HIGH,
            id = 1,
            fromName = "Ana",
            fromAddr = "ana@example.org",
            subject = "Lunch",
            snippet = "",
            date = 0,
            isSeen = true,
            isFlagged = false,
            hasAttachments = false,
            colourFlags = emptyList(),
        )

    private val detail =
        MessageDetail(
            priority = Priority.HIGH,
            id = 1,
            folderId = 7,
            from = MessageAddress("Ana", "ana@example.org"),
            to = listOf(MessageAddress("Me", "me@example.org")),
            cc = emptyList(),
            date = 1_764_700_000,
            subject = "Lunch",
            isSeen = true,
            isFlagged = false,
            body = MessageBody.Plain("Noon?"),
            attachments = emptyList(),
        )

    /** The icon the row says it draws for its priority; null when it draws none. */
    private fun drawnPriority(): Int? =
        compose
            .onNode(SemanticsMatcher.keyIsDefined(RowLinesKey))
            .fetchSemanticsNode()
            .config
            .getOrNull(RowPriorityKey)

    @Test
    fun talkBackHearsHighPriorityOnly() {
        val high = rowDescription(message, "Ana", "Lunch", "", resources)
        assertTrue(high, high.contains("High priority."))
        for (other in listOf(Priority.NORMAL, Priority.LOW)) {
            val said = rowDescription(message.copy(priority = other), "Ana", "Lunch", "", resources)
            assertFalse(said, said.contains("priority", ignoreCase = true))
        }
    }

    @Test
    fun aHighRowDrawsTheMarker() {
        compose.setContent { MailcraneTheme { MessageRow(message, now, Locale.UK) } }
        assertEquals(R.drawable.ic_mc_priority_high, drawnPriority())
    }

    @Test
    fun aLowRowDrawsNothing() {
        compose.setContent { MailcraneTheme { MessageRow(message.copy(priority = Priority.LOW), now, Locale.UK) } }
        assertNull(drawnPriority())
    }

    @Test
    fun aThreadRowTakesItsNewestMessagesPriority() {
        val thread = ThreadSummary(7, "Lunch", listOf("Ana", "Bob"), 3u, 0u, 0, false, false, 1)
        compose.setContent { MailcraneTheme { ThreadRow(thread, message, now, Locale.UK) {} } }
        assertEquals(R.drawable.ic_mc_priority_high, drawnPriority())
    }

    @Test
    fun theHeaderNamesHighPriorityInText() {
        compose.setContent { MailcraneTheme { Headers(detail, expanded = false) {} } }
        compose.onNodeWithTag(MESSAGE_PRIORITY, useUnmergedTree = true).assertExists()
        compose.onNodeWithText("High priority").assertExists()
    }

    @Test
    fun theHeaderShowsNothingForNormalOrLow() {
        var shown by mutableStateOf(detail.copy(priority = Priority.NORMAL))
        compose.setContent { MailcraneTheme { Headers(shown, expanded = false) {} } }
        compose.onNodeWithTag(MESSAGE_PRIORITY, useUnmergedTree = true).assertDoesNotExist()
        shown = detail.copy(priority = Priority.LOW)
        compose.onNodeWithTag(MESSAGE_PRIORITY, useUnmergedTree = true).assertDoesNotExist()
    }
}
