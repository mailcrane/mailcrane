package app.mailcrane.ui.message

import android.app.Application
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.style.ResolvedTextDirection
import androidx.compose.ui.text.style.ResolvedTextDirection.Ltr
import androidx.compose.ui.text.style.ResolvedTextDirection.Rtl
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
 * #1344: each paragraph of a plain body takes its direction from its own first strong character, as `dir="auto"`
 * would per paragraph, whatever the device's layout direction: an Arabic or Hebrew paragraph is right-to-left, an
 * English one left-to-right, in the same message. The folded quote follows the same rule.
 */
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class ParagraphDirectionTest {
    @get:Rule
    val compose = createComposeRule()

    private val arabic = "هذا نص تجريبي بالعربية مع English words و 123 رقم."
    private val english = "An English paragraph with عربي inside."
    private val hebrew = "זהו טקסט לדוגמה עם English ו-42."

    // Starts with digits, which are weak, so its first strong character is Arabic (UAX #9 P2).
    private val digitsFirst = "123 رقم"

    // A RIGHT-TO-LEFT OVERRIDE left open at the end of a paragraph mustn't carry into the next (UAX #9 X8); its base
    // direction stays LTR (the override isn't a strong character), the next paragraph's runs are checked below.
    private val openOverride = "Override \u202Eleft open"

    private fun message(body: MessageBody) =
        MessageDetail(
            priority = Priority.NORMAL,
            id = 1,
            folderId = 7,
            from = MessageAddress("Ben", "ben@example.org"),
            to = listOf(MessageAddress("Me", "me@example.org")),
            cc = emptyList(),
            date = 1_764_700_000,
            subject = "Paragraphs",
            isSeen = true,
            isFlagged = false,
            body = body,
            attachments = emptyList(),
        )

    private fun show(body: MessageBody) {
        compose.setContent {
            MailcraneTheme {
                MessageContent(
                    state = MessageState.Ready(message(body), remoteAllowed = false),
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

    private fun layout(tag: String): TextLayoutResult {
        val results = mutableListOf<TextLayoutResult>()
        compose
            .onNodeWithTag(tag)
            .fetchSemanticsNode()
            .config[SemanticsActions.GetTextLayoutResult]
            .action!!
            .invoke(results)
        return results.single()
    }

    /** The resolved direction of each paragraph of [paragraphs], joined by blank lines, as laid out under [tag]. */
    private fun directions(
        tag: String,
        paragraphs: List<String>,
    ): List<ResolvedTextDirection> {
        val result = layout(tag)
        var start = 0
        return paragraphs.map { p ->
            val direction = result.getParagraphDirection(start + 1)
            start += p.length + 2
            direction
        }
    }

    private val paragraphs = listOf(arabic, english, hebrew, digitsFirst, openOverride, english)
    private val expected = listOf(Rtl, Ltr, Rtl, Rtl, Ltr, Ltr)

    @Test
    fun eachPlainParagraphTakesItsOwnDirectionOnAnEnglishDevice() {
        show(MessageBody.Plain(paragraphs.joinToString("\n\n"), quoted = null))
        assertEquals(expected, directions("message-plain", paragraphs))
    }

    @Test
    fun aShortArabicBodyEndsAtTheRightEdge() {
        show(MessageBody.Plain("\u0645\u0631\u062D\u0628\u0627", quoted = null))
        val result = layout("message-plain")
        // Laid out across the full width, its one line sits in the right half (#1859 QA, row 1).
        assertTrue(result.getLineLeft(0) > result.size.width / 2f)
        assertEquals(result.size.width.toFloat(), result.getLineRight(0), 1f)
    }

    @Test
    fun anOverrideLeftOpenEndsWithItsParagraph() {
        val text = paragraphs.joinToString("\n\n")
        show(MessageBody.Plain(text, quoted = null))
        val result = layout("message-plain")
        val override = text.indexOf(openOverride)
        // The override works inside its own paragraph: "left open" is drawn right to left...
        assertEquals(Rtl, result.getBidiRunDirection(override + openOverride.indexOf("left") + 1))
        // ...and stops there: the next paragraph's words are left to right again.
        assertEquals(Ltr, result.getBidiRunDirection(override + openOverride.length + 3))
    }

    @Test
    @Config(qualifiers = "ar-rEG-ldrtl")
    fun anEnglishParagraphStaysLeftToRightOnAnArabicDevice() {
        show(MessageBody.Plain(paragraphs.joinToString("\n\n"), quoted = null))
        assertEquals(expected, directions("message-plain", paragraphs))
    }

    @Test
    fun theFoldedQuoteFollowsTheSameRule() {
        val quoted = listOf(english, "> $arabic")
        show(MessageBody.Plain("Thanks!", quoted = quoted.joinToString("\n\n")))
        compose.onNodeWithTag(MESSAGE_QUOTED_TOGGLE).performScrollTo().performClick()
        compose.waitForIdle()
        // A quote's leading ">" is neutral, so the Arabic line is still right-to-left.
        assertEquals(listOf(Ltr, Rtl), directions(MESSAGE_QUOTED_PLAIN, quoted))
    }
}
