package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.style.ResolvedTextDirection.Ltr
import androidx.compose.ui.text.style.ResolvedTextDirection.Rtl
import androidx.compose.ui.unit.dp
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.Priority
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * #2250: a plain body with a very long unbroken line is drawn as one Text per piece ([chunkPlain]), and a huge one
 * shows [PLAIN_SHOWN_CHARS] at a time behind "Show the rest", so opening it never lays out one huge Text.
 */
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class PlainBodyLongLineTest {
    @get:Rule
    val compose = createComposeRule()

    /** Message [id] with a plain [text] body, as the reader shows it. */
    private fun ready(
        text: String,
        quoted: String? = null,
        id: Long = 1,
    ) = MessageState.Ready(
        MessageDetail(
            priority = Priority.NORMAL,
            id = id,
            folderId = 7,
            from = MessageAddress("Ben", "ben@example.org"),
            to = listOf(MessageAddress("Me", "me@example.org")),
            cc = emptyList(),
            date = 1_764_700_000,
            subject = "Long line",
            isSeen = true,
            isFlagged = false,
            body = MessageBody.Plain(text, quoted = quoted),
            attachments = emptyList(),
        ),
        remoteAllowed = false,
    )

    private fun show(
        text: String,
        quoted: String? = null,
    ) {
        compose.setContent {
            MailcraneTheme {
                MessageContent(
                    state = ready(text, quoted),
                    onBack = {},
                    onRetry = {},
                    onLoadRemoteImages = {},
                    inlinePart = { null },
                    onOpenLink = {},
                )
            }
        }
        compose.waitForIdle()
    }

    /**
     * Shows [body] on a [StateRestorationTester], taps "Show the rest", then emulates a rotation: the activity's
     * state is saved and restored, and the reader reads the message again through the loading state, which takes
     * the body out of the composition (#2250 QA row 4). [viewModel] stands in for the reader's view model, which
     * outlives the rotation; without it, [MessageContent] holds the count.
     */
    private fun tapThenRotate(
        body: String,
        viewModel: Boolean,
    ) {
        val restoration = StateRestorationTester(compose)
        // The view model's state and saved handle: kept across the rotation, as a ViewModel is.
        var state: MessageState by mutableStateOf(ready(body))
        var held by mutableStateOf(PlainShown())
        restoration.setContent {
            MailcraneTheme {
                MessageContent(
                    state = state,
                    onBack = {},
                    onRetry = {},
                    onLoadRemoteImages = {},
                    inlinePart = { null },
                    onOpenLink = {},
                    plainShown = held,
                    onShowMorePlain = if (viewModel) ({ id, quoted -> held = held.more(id, quoted) }) else null,
                )
            }
        }
        compose.waitForIdle()
        compose.onNodeWithTag("message-plain-more").performScrollTo().performClick()
        compose.waitForIdle()
        compose.onNodeWithTag("message-plain-more").assertDoesNotExist()
        restoration.emulateSavedInstanceStateRestore()
        state = MessageState.Loading
        compose.waitForIdle()
        state = ready(body)
        compose.waitForIdle()
    }

    private fun layout(tag: String): TextLayoutResult {
        val results = mutableListOf<TextLayoutResult>()
        compose
            .onNodeWithTag(tag, useUnmergedTree = true)
            .fetchSemanticsNode()
            .config[SemanticsActions.GetTextLayoutResult]
            .action!!
            .invoke(results)
        return results.single()
    }

    @Test
    fun aLongRunIsDrawnInPieces() {
        show("a".repeat(200_000))
        compose.onNodeWithTag("message-plain").assertExists()
        // 100 pieces of 2,000: no single Text holds the whole run.
        assertEquals(2_000, layout("message-plain-0").layoutInput.text.length)
        compose.onNodeWithTag("message-plain-99", useUnmergedTree = true).assertExists()
        compose.onNodeWithTag("message-plain-100", useUnmergedTree = true).assertDoesNotExist()
        // Exactly 200,000 characters: all of it fits under the cap, so there's no button.
        compose.onNodeWithTag("message-plain-more").assertDoesNotExist()
    }

    @Test
    fun aHugeBodyShowsTheRestOnTap() {
        show("a".repeat(250_000) + " https://example.org/end")
        compose.onNodeWithTag("message-plain-99", useUnmergedTree = true).assertExists()
        compose.onNodeWithTag("message-plain-100", useUnmergedTree = true).assertDoesNotExist()
        compose
            .onNodeWithTag("message-plain-more")
            .assertHeightIsAtLeast(48.dp)
            .performScrollTo()
            .performClick()
        compose.waitForIdle()
        // Another 200,000 is more than is left: everything is shown, the link at the end included, and the button goes.
        compose.onNodeWithTag("message-plain-125", useUnmergedTree = true).assertExists()
        compose.onNodeWithTag("message-plain-more").assertDoesNotExist()
        assertTrue(
            layout("message-plain-125")
                .layoutInput.text.text
                .endsWith("https://example.org/end"),
        )
    }

    @Test
    fun theRestStaysShownAcrossARotation() {
        tapThenRotate("a".repeat(250_000) + " https://example.org/end", viewModel = true)
        compose.onNodeWithTag("message-plain-125", useUnmergedTree = true).assertExists()
        compose.onNodeWithTag("message-plain-more").assertDoesNotExist()
    }

    @Test
    fun theRestStaysShownAcrossARotationWithoutAViewModel() {
        tapThenRotate("a".repeat(250_000) + " https://example.org/end", viewModel = false)
        compose.onNodeWithTag("message-plain-125", useUnmergedTree = true).assertExists()
        compose.onNodeWithTag("message-plain-more").assertDoesNotExist()
    }

    @Test
    fun anotherMessageOpensAtTheFirstPage() {
        // The count is the message's: one shown in full doesn't make the next one, as long, open in full.
        var held = PlainShown().more(1, quoted = false)
        assertEquals(PLAIN_SHOWN_CHARS * 2, held.of(1).body)
        assertEquals(PLAIN_SHOWN_CHARS, held.of(2).body)
        held = held.more(2, quoted = true)
        assertEquals(PlainShown(2, PLAIN_SHOWN_CHARS, PLAIN_SHOWN_CHARS * 2), held)
        assertEquals(held, PlainShown.from(held.toLongArray()))
        assertEquals(PlainShown(), PlainShown.from(null))
    }

    @Test
    fun theButtonHasASpokenLabel() {
        show("a".repeat(250_000))
        compose.onNodeWithText("Show the rest of this message").assertExists()
    }

    @Test
    fun theQuotedPartIsCutTheSameWay() {
        show("Thanks!", quoted = "b".repeat(250_000))
        compose.onNodeWithTag(MESSAGE_QUOTED_TOGGLE).performScrollTo().performClick()
        compose.waitForIdle()
        compose.onNodeWithTag("$MESSAGE_QUOTED_PLAIN-0", useUnmergedTree = true).assertExists()
        compose.onNodeWithTag("$MESSAGE_QUOTED_PLAIN-100", useUnmergedTree = true).assertDoesNotExist()
        compose.onNodeWithTag("$MESSAGE_QUOTED_PLAIN-more").assertExists()
    }

    @Test
    fun anOrdinaryBodyIsStillOneText() {
        show("Hi Ann,\n\nSee you at ten.\n")
        assertEquals("Hi Ann,\n\nSee you at ten.\n", layout("message-plain").layoutInput.text.text)
        compose.onNodeWithTag("message-plain-0", useUnmergedTree = true).assertDoesNotExist()
    }

    @Test
    fun aPieceContinuingARightToLeftParagraphStaysRightToLeft() {
        val arabic = "مرحبا "
        // The second piece starts with Latin words: on its own it would be left to right.
        // Over the prose limit, so the paragraph is cut although it has spaces.
        val body = arabic.repeat(330) + "Latin words and 123 ".repeat(600) + "\nEnglish after."
        show(body)
        val second = layout("message-plain-1")
        assertTrue(
            second.layoutInput.text.text
                .startsWith("Latin"),
        )
        assertEquals(Rtl, second.getParagraphDirection(0))
        // The next paragraph, in a piece of its own, takes its own direction again (#1344).
        val last = layout("message-plain-${chunkPlain(body).lastIndex}")
        assertEquals(Ltr, last.getParagraphDirection(last.layoutInput.text.length - 1))
    }

    @Test
    fun aPieceEndingWithALineBreakDrawsNoExtraEmptyLine() {
        show("line\n".repeat(1_000))
        val piece = layout("message-plain-0")
        assertTrue(
            piece.layoutInput.text.text
                .endsWith("\n"),
        )
        val drawn =
            compose
                .onNodeWithTag("message-plain-0", useUnmergedTree = true)
                .fetchSemanticsNode()
                .size.height
        val last = piece.lineCount - 1
        val emptyLine = piece.getLineBottom(last) - piece.getLineTop(last)
        // Its height is the Text's less the empty line its trailing break adds.
        assertEquals(piece.size.height - emptyLine, drawn.toFloat(), 1f)
    }

    @Test
    fun aLinkACutRunsThroughOpensTheWholeUrlFromEitherPiece() {
        val url = "https://example.org/" + "segment/".repeat(400)
        show("See $url")
        val first = layout("message-plain-0").layoutInput.text
        val second = layout("message-plain-1").layoutInput.text
        assertTrue(second.text.isNotEmpty() && url.endsWith(second.text))
        // Both halves are one link to the whole URL, not two links to its halves.
        val firstLinks = first.getLinkAnnotations(0, first.length).map { (it.item as LinkAnnotation.Clickable).tag }
        val secondLinks = second.getLinkAnnotations(0, second.length).map { (it.item as LinkAnnotation.Clickable).tag }
        assertEquals(listOf(url), firstLinks)
        assertEquals(listOf(url), secondLinks)
    }
}
