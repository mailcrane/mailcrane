package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import app.mailcrane.R
import app.mailcrane.a11y.assertAccessible
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.Priority
import app.mailcrane.core.ReplyKind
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

/**
 * #1361: at font scale 2.0 on a 320 dp wide phone (1080 px at 540 dpi, as reported), the open message's header and
 * reply bar left about two lines for the body. The header now starts compact and the bar is always one row. The
 * font scale is set on the configuration, so text grows as on a device (Android 14's non-linear scaling).
 */
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB-w320dp-h711dp", fontScale = 2f)
class MessageHeaderLargeTextTest {
    @get:Rule
    val compose = createComposeRule()

    private val app = ApplicationProvider.getApplicationContext<Application>()

    /** One body line's height in px at the test's density, from the theme, not from the code under test. */
    private var bodyLinePx = 0f

    /** The reference message from the spec: a plain body of 20 lines. */
    private val reference =
        MessageDetail(
            priority = Priority.NORMAL,
            id = 1,
            folderId = 7,
            from = MessageAddress("Test Sender", "sender@example.org"),
            to = listOf(MessageAddress("Me", "me@example.org")),
            cc = emptyList(),
            date = 1_764_700_000,
            subject = "Test message about the quarterly planning review",
            isSeen = true,
            isFlagged = false,
            body = MessageBody.Plain((1..20).joinToString("\n") { "Line $it of the body" }),
            attachments = emptyList(),
        )

    private fun screen(
        message: MessageDetail,
        onReply: (ReplyKind) -> Unit = {},
    ): @Composable () -> Unit =
        {
            val lineHeight = MaterialTheme.typography.bodyLarge.lineHeight
            bodyLinePx = with(LocalDensity.current) { lineHeight.toPx() }
            Box(Modifier.size(320.dp, 711.dp)) {
                MessageContent(
                    state = MessageState.Ready(message, remoteAllowed = false),
                    onBack = {},
                    onRetry = {},
                    onLoadRemoteImages = {},
                    inlinePart = { null },
                    onOpenLink = {},
                    onReply = onReply,
                )
            }
        }

    private fun show(
        message: MessageDetail = reference,
        onReply: (ReplyKind) -> Unit = {},
    ) = compose.setContent { MailcraneTheme { screen(message, onReply)() } }

    private val replyLabels =
        listOf(R.string.message_reply, R.string.message_reply_all, R.string.message_forward).map(app::getString)

    private fun px(dp: Dp) = with(compose.density) { dp.toPx() }

    private fun layoutOf(node: SemanticsNodeInteraction): TextLayoutResult {
        val results = mutableListOf<TextLayoutResult>()
        node
            .fetchSemanticsNode()
            .config[SemanticsActions.GetTextLayoutResult]
            .action!!
            .invoke(results)
        return results.single()
    }

    private fun text(node: SemanticsNodeInteraction): String =
        node.fetchSemanticsNode().config[SemanticsProperties.Text].joinToString("") { it.text }

    @Test
    fun bodyGetsFourLinesAt2xOn320dp() {
        show()
        compose.waitForIdle()
        val scroll = compose.onNodeWithTag(MESSAGE_SCROLL).fetchSemanticsNode().boundsInRoot
        val body = compose.onNodeWithTag("message-plain", useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
        val lines = (scroll.bottom - body.top) / bodyLinePx
        assertTrue("at least 4 body lines show without scrolling: $lines", lines >= 4f)
        val bar = compose.onNodeWithTag(REPLY_BAR).getUnclippedBoundsInRoot()
        assertTrue("the reply bar is at most 64 dp tall: $bar", bar.bottom - bar.top <= 64.dp)
    }

    @Test
    fun replyBarIsOneRowAt2x() {
        var width by mutableStateOf(320.dp)
        compose.setContent { MailcraneTheme { Box(Modifier.width(width)) { ReplyBar(onReply = {}) } } }
        for (w in listOf(320.dp, 240.dp, 120.dp)) {
            width = w
            compose.waitForIdle()
            assertOneRow(w)
        }
    }

    private fun assertOneRow(width: Dp) {
        val tops =
            compose.onAllNodes(hasClickAction()).fetchSemanticsNodes().map { it.boundsInRoot.top }
        assertEquals("three buttons at $width: $tops", 3, tops.size)
        assertTrue("one row at $width: $tops", tops.all { it == tops[0] })
        val bar = compose.onNodeWithTag(REPLY_BAR).getUnclippedBoundsInRoot()
        assertTrue("at most 64 dp tall at $width: $bar", bar.bottom - bar.top <= 64.dp)
    }

    @Test
    fun iconOnlyButtonsReadTheirLabelsAndShowTooltip() {
        val replies = mutableListOf<ReplyKind>()
        show(onReply = { replies += it })
        compose.waitForIdle()
        // Before the long-presses: each open tooltip is a popup, another root, and onRoot() wants exactly one.
        compose.assertAccessible("message at 320 dp and 2.0, icon-only bar")
        val kinds = listOf(ReplyKind.REPLY, ReplyKind.REPLY_ALL, ReplyKind.FORWARD)
        for ((label, kind) in replyLabels.zip(kinds)) {
            val button = compose.onNodeWithContentDescription(label)
            val node = button.fetchSemanticsNode()
            assertEquals(listOf(label), node.config.getOrNull(SemanticsProperties.ContentDescription))
            val size = node.layoutInfo
            assertTrue("$label is at least 48 dp wide", size.width >= px(48.dp) - 0.5f)
            assertTrue("$label is at least 48 dp tall", size.height >= px(48.dp) - 0.5f)
            button.performSemanticsAction(SemanticsActions.OnClick)
            assertEquals(kind, replies.last())
            button.performSemanticsAction(SemanticsActions.OnLongClick)
            compose.waitForIdle()
            compose.onNodeWithText(label).assertExists("a long-press shows '$label'")
        }
    }

    @Test
    fun senderAddressIsNeverEllipsized() {
        val address = "a.very.long.local.part.with.dots.and.more@sub.domain.example.org"
        show(reference.copy(from = MessageAddress("bank.example.com", address)))
        compose.waitForIdle()
        val line = compose.onNodeWithTag(SENDER_ADDRESS, useUnmergedTree = true)
        assertEquals(address, text(line))
        val layout = layoutOf(line)
        for (i in 0 until layout.lineCount) assertFalse("line $i is not ellipsized", layout.isLineEllipsized(i))
        assertFalse("not cut off", layout.didOverflowHeight)
    }

    @Test
    fun senderWithoutANameShowsTheAddressWhole() {
        show(reference.copy(from = MessageAddress("", "sender@example.org")))
        compose.waitForIdle()
        val line = compose.onNodeWithTag(SENDER_ADDRESS, useUnmergedTree = true)
        assertEquals("From sender@example.org", text(line))
        val layout = layoutOf(line)
        for (i in 0 until layout.lineCount) assertFalse("line $i is not ellipsized", layout.isLineEllipsized(i))
    }

    @Test
    fun toggleExpandsAndSurvivesRecreation() {
        var message by mutableStateOf(reference)
        val restore = StateRestorationTester(compose)
        restore.setContent { MailcraneTheme { screen(message)() } }
        val show = app.getString(R.string.message_header_show_details)
        val hide = app.getString(R.string.message_header_hide_details)
        val toggle = compose.onNodeWithTag(HEADER_TOGGLE)
        assertEquals(listOf(show), toggle.fetchSemanticsNode().config.getOrNull(SemanticsProperties.ContentDescription))
        assertEquals(
            app.getString(R.string.message_header_details_collapsed),
            toggle.fetchSemanticsNode().config.getOrNull(SemanticsProperties.StateDescription),
        )
        toggle.performClick()
        compose.waitForIdle()
        assertEquals(listOf(hide), toggle.fetchSemanticsNode().config.getOrNull(SemanticsProperties.ContentDescription))
        assertEquals(
            app.getString(R.string.message_header_details_expanded),
            toggle.fetchSemanticsNode().config.getOrNull(SemanticsProperties.StateDescription),
        )
        // Expanded is today's header: "From Name <address>".
        compose.onNodeWithText("From Test Sender <sender@example.org>", useUnmergedTree = true).assertExists()
        compose.assertAccessible("message at 320 dp and 2.0, expanded header")

        restore.emulateSavedInstanceStateRestore()
        compose.waitForIdle()
        assertEquals(
            "still expanded after a rotation",
            listOf(hide),
            toggle.fetchSemanticsNode().config.getOrNull(SemanticsProperties.ContentDescription),
        )

        message = reference.copy(id = 2)
        compose.waitForIdle()
        assertEquals(
            "the next message opens compact",
            listOf(show),
            toggle.fetchSemanticsNode().config.getOrNull(SemanticsProperties.ContentDescription),
        )
    }

    @Test
    fun collapsedFieldsKeepFullSemanticsText() {
        val subject = "A very long subject ".repeat(15).trim()
        val to = (1..50).map { MessageAddress("Recipient $it", "r$it@example.org") }
        show(reference.copy(subject = subject, to = to))
        compose.waitForIdle()
        val heading = compose.onNodeWithText(subject, useUnmergedTree = true)
        assertEquals("the subject reads whole", subject, text(heading))
        assertTrue("the subject is still a heading", SemanticsProperties.Heading in heading.fetchSemanticsNode().config)
        val subjectLayout = layoutOf(heading)
        assertEquals("three lines at most", 3, subjectLayout.lineCount)
        assertTrue("ellipsized", subjectLayout.isLineEllipsized(2))
        val toText = "To " + to.joinToString(", ") { "${it.name} <${it.email}>" }
        val toLine = compose.onNodeWithText(toText, useUnmergedTree = true)
        assertEquals("To reads whole", toText, text(toLine))
        assertEquals("To is one line", 1, layoutOf(toLine).lineCount)
        compose.assertAccessible("message at 320 dp and 2.0, compact header")
    }

    @Test
    fun headerScrollsAwayWithBody() {
        show()
        compose.waitForIdle()
        repeat(3) { compose.onNodeWithTag(MESSAGE_SCROLL).performTouchInput { swipeUp() } }
        compose.waitForIdle()
        val scrollTop =
            compose
                .onNodeWithTag(MESSAGE_SCROLL)
                .fetchSemanticsNode()
                .boundsInRoot.top
        val header = compose.onNodeWithTag(MESSAGE_HEADER).getUnclippedBoundsInRoot()
        assertTrue("the header has scrolled off: ${header.bottom} vs $scrollTop", px(header.bottom) <= scrollTop)
    }
}
