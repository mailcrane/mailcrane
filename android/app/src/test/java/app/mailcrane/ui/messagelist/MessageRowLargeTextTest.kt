package app.mailcrane.ui.messagelist

import android.app.Application
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import app.mailcrane.a11y.cutOff
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.settings.MailboxDensity
import app.mailcrane.ui.theme.LocalMailboxDensity
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.time.LocalDateTime
import java.time.ZoneId
import java.time.ZonedDateTime
import java.util.Locale

/**
 * #1485: at 200 % text a conversation's long date ("11/21/2025, 11:32 PM") left the sender one letter. Now the date
 * moves under the sender when they can't share the line, and the list's short date still shares it. Native graphics,
 * so text is measured as on a device; US English, so the dates are known before the run.
 */
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rUS-w411dp-h891dp")
class MessageRowLargeTextTest {
    @get:Rule
    val compose = createComposeRule()

    private val zone = ZoneId.of("America/New_York")
    private val now = ZonedDateTime.of(LocalDateTime.of(2026, 12, 6, 9, 0), zone)

    /** A date in an earlier year: the conversation shows it in full, with the time. */
    private val earlier = ZonedDateTime.of(LocalDateTime.of(2025, 11, 21, 23, 32), zone).toEpochSecond()
    private val conversationDate = formatConversationDate(earlier, now, Locale.US, false)
    private val listDate = formatListDate(earlier, now, Locale.US, false)

    private var fontScale by mutableFloatStateOf(1f)

    // What's shown, switched through state: a test sets its content once (the rule refuses a second time).
    private var sender by mutableStateOf("")
    private var date by mutableStateOf("")
    private var rowDensity by mutableStateOf(MailboxDensity.COMFORTABLE)
    private var shown = false

    /** About what a comfortable 411 dp row leaves its text column at 200 % (picture, dot and paddings). */
    private val lineWidth = 315.dp

    private fun showOnce(content: @Composable () -> Unit) {
        if (!shown) {
            shown = true
            compose.setContent {
                val base = LocalDensity.current
                CompositionLocalProvider(LocalDensity provides Density(base.density, fontScale)) {
                    MailcraneTheme { content() }
                }
            }
        }
        compose.waitForIdle()
    }

    private fun line(
        sender: String,
        date: String,
    ) {
        this.sender = sender
        this.date = date
        showOnce {
            Column(Modifier.width(lineWidth)) {
                SenderDateLine(
                    sender = this@MessageRowLargeTextTest.sender,
                    date = this@MessageRowLargeTextTest.date,
                    unread = false,
                    modifier = Modifier.testTag("line"),
                )
            }
        }
    }

    private fun layoutOf(node: SemanticsNodeInteraction): TextLayoutResult {
        val results = mutableListOf<TextLayoutResult>()
        node
            .fetchSemanticsNode()
            .config[SemanticsActions.GetTextLayoutResult]
            .action!!
            .invoke(results)
        return results.single()
    }

    private fun text(value: String) = compose.onNodeWithText(value, useUnmergedTree = true)

    private fun assertWhole(
        value: String,
        lines: Int? = null,
    ) {
        val layout = layoutOf(text(value))
        assertEquals(value, layout.layoutInput.text.text)
        for (i in 0 until layout.lineCount) assertFalse("$value: line $i ellipsized", layout.isLineEllipsized(i))
        // Not hasVisualOverflow: a test's layout result reports width overflow against the whole width the text was
        // offered (A11yChecks' clippedSideways says so), so every text "overflowed" in CI.
        assertFalse("$value cut off", cutOff(layout))
        if (layout.lineCount == 1) {
            val needs = layout.multiParagraph.intrinsics.maxIntrinsicWidth
            assertTrue("$value: needs $needs, has ${layout.size.width}", needs <= layout.size.width + 0.5f)
        }
        if (lines != null) assertEquals("$value lines", lines, layout.lineCount)
    }

    private fun dateIsBelowTheSender(
        sender: String,
        date: String,
    ): Boolean = text(date).getBoundsInRoot().top >= text(sender).getBoundsInRoot().bottom

    @Test
    fun atTwiceTheSizeTheSenderIsWholeAndTheDateGoesUnderIt() {
        fontScale = 2f
        for (sender in listOf("Frank Example", "Tess Example")) {
            line(sender, conversationDate)
            assertWhole(sender, lines = 1)
            assertWhole(conversationDate)
            assertTrue("date under $sender", dateIsBelowTheSender(sender, conversationDate))
        }
    }

    @Test
    fun atNormalSizeTheyShareALine() {
        line("Frank Example", conversationDate)
        assertWhole("Frank Example", lines = 1)
        assertWhole(conversationDate, lines = 1)
        assertFalse("date beside the sender", dateIsBelowTheSender("Frank Example", conversationDate))
    }

    @Test
    fun theListsShortDateSharesTheLineAtBothSizes() {
        for (scale in listOf(1f, 2f)) {
            fontScale = scale
            line("Frank Example", listDate)
            assertWhole("Frank Example", lines = 1)
            assertFalse("list date beside the sender at $scale", dateIsBelowTheSender("Frank Example", listDate))
        }
    }

    @Test
    fun aSenderLongerThanTheLineEndsInAnEllipsisAndTheDateStaysOnScreen() {
        val long = "Frank Example from the Planning Committee of example.org"
        fontScale = 2f
        line(long, conversationDate)
        val sender = layoutOf(text(long))
        assertEquals(1, sender.lineCount)
        assertTrue("ellipsized", sender.isLineEllipsized(0))
        assertWhole(conversationDate)
        val width = compose.onNodeWithText(conversationDate, useUnmergedTree = true).getBoundsInRoot()
        assertTrue("date on screen", width.right <= lineWidth)
    }

    @Test
    fun anEmptyDateLeavesNoSecondLine() {
        fontScale = 2f
        line("Frank Example", "")
        val line = compose.onNodeWithTag("line").getBoundsInRoot()
        val sender = text("Frank Example").getBoundsInRoot()
        assertEquals(sender.bottom - sender.top, line.bottom - line.top)
    }

    @Test
    fun aShortSenderKeepsTheLongDateBesideIt() {
        fontScale = 2f
        line("Al", conversationDate)
        assertWhole("Al", lines = 1)
        assertFalse("date beside Al", dateIsBelowTheSender("Al", conversationDate))
    }

    @Test
    fun sharesALineByTheSendersRoom() {
        // Room 300 - 100 - 8 = 192: enough for a 150 sender, and for a 400 one since half the line is 150.
        assertTrue(sharesALine(width = 300, senderWidth = 150, dateWidth = 100, gap = 8))
        assertTrue(sharesALine(width = 300, senderWidth = 400, dateWidth = 100, gap = 8))
        // Room 300 - 250 - 8 = 42: less than a 60 sender and than half the line.
        assertFalse(sharesALine(width = 300, senderWidth = 60, dateWidth = 250, gap = 8))
        // A sender that fits whole keeps the line, however long the date.
        assertTrue(sharesALine(width = 300, senderWidth = 30, dateWidth = 250, gap = 8))
        assertTrue(sharesALine(width = 300, senderWidth = 1_000, dateWidth = 0, gap = 8))
    }

    private val message =
        MessageSummary(
            priority = Priority.NORMAL,
            id = 1,
            fromName = "Frank Example",
            fromAddr = "frank@example.org",
            subject = "Re: Train times for the trip",
            snippet = "The 9:15 gets in at noon",
            date = earlier,
            isSeen = true,
            isFlagged = false,
            hasAttachments = false,
        )

    private fun rowHeights(density: MailboxDensity): Pair<Float, Float> {
        rowDensity = density
        showOnce {
            CompositionLocalProvider(LocalMailboxDensity provides rowDensity) {
                Column(Modifier.width(411.dp)) {
                    MessageRow(message, now, Locale.US, Modifier.testTag("list"), dateStyle = RowDateStyle.LIST)
                    MessageRow(
                        message,
                        now,
                        Locale.US,
                        Modifier.testTag("conversation"),
                        dateStyle = RowDateStyle.CONVERSATION,
                    )
                }
            }
        }
        val list = compose.onNodeWithTag("list").getBoundsInRoot()
        val conversation = compose.onNodeWithTag("conversation").getBoundsInRoot()
        return (list.bottom - list.top).value to (conversation.bottom - conversation.top).value
    }

    /** Fails on main: there the conversation row kept the date beside a one-letter sender, at the list's height. */
    @Test
    fun aConversationRowAtTwiceTheSizeGrowsForTheDateLine() {
        for (density in MailboxDensity.entries) {
            fontScale = 2f
            val (list, conversation) = rowHeights(density)
            assertTrue("$density: conversation $conversation taller than list $list", conversation > list + 10f)
        }
    }

    @Test
    fun atNormalSizeBothRowsAreTheSameHeight() {
        for (density in MailboxDensity.entries) {
            val (list, conversation) = rowHeights(density)
            assertEquals("$density", list, conversation, 0.5f)
        }
    }
}
