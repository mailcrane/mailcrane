package app.mailcrane.ui.messagelist

import android.app.Application
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.style.ResolvedTextDirection
import androidx.compose.ui.text.style.ResolvedTextDirection.Ltr
import androidx.compose.ui.text.style.ResolvedTextDirection.Rtl
import androidx.compose.ui.unit.dp
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.settings.MailboxDensity
import app.mailcrane.ui.theme.LocalMailboxDensity
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.time.LocalDateTime
import java.time.ZoneId
import java.time.ZonedDateTime
import java.util.Locale

/**
 * #3000: a row's subject is laid out in its own text's direction, with or without a reply prefix, so an Arabic or
 * Hebrew subject is on the right in an English layout, as the reader's header and a "Re: " row (#1868) are. The
 * line's side is read from where its (zero-width, under Robolectric) text starts, so this checks the alignment
 * the eye sees, not only the paragraph's direction.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class RowSubjectDirectionTest {
    @get:Rule
    val compose = createComposeRule()

    private val zone = ZoneId.of("Europe/London")
    private val now = ZonedDateTime.of(LocalDateTime.of(2026, 11, 24, 15, 0), zone)

    private val arabic = "\u0645\u0631\u062D\u0628\u0627 \u0628\u0627\u0644\u0639\u0627\u0644\u0645"
    private val hebrew = "\u05E9\u05DC\u05D5\u05DD"

    private fun message(
        subject: String,
        snippet: String = "",
    ) = MessageSummary(
        priority = Priority.NORMAL,
        id = 4,
        fromName = "Ben",
        fromAddr = "ben@example.org",
        subject = subject,
        snippet = snippet,
        date = ZonedDateTime.of(LocalDateTime.of(2026, 11, 24, 9, 0), zone).toEpochSecond(),
        isSeen = true,
        isFlagged = false,
        hasAttachments = false,
    )

    private fun show(
        subject: String,
        density: MailboxDensity = MailboxDensity.COMFORTABLE,
        snippet: String = "",
    ) {
        compose.setContent {
            MailcraneTheme {
                CompositionLocalProvider(LocalMailboxDensity provides density) {
                    MessageRow(
                        message = message(subject, snippet),
                        now = now,
                        locale = Locale.UK,
                        modifier = Modifier.width(360.dp).testTag("row"),
                    )
                }
            }
        }
        compose.waitForIdle()
    }

    /** The subject's layout: its Text found in the unmerged tree by [line], the text it draws. */
    private fun layout(line: String): TextLayoutResult {
        val results = mutableListOf<TextLayoutResult>()
        compose
            .onNode(hasText(line), useUnmergedTree = true)
            .fetchSemanticsNode()
            .config[SemanticsActions.GetTextLayoutResult]
            .action!!
            .invoke(results)
        return results.single()
    }

    /** The paragraph's direction, and the side of the line its text is drawn on. */
    private fun laidOut(line: String): Pair<ResolvedTextDirection, ResolvedTextDirection> {
        val result = layout(line)
        val right = result.getLineLeft(0) > result.size.width / 2f
        return result.getParagraphDirection(0) to if (right) Rtl else Ltr
    }

    @Test
    fun anArabicSubjectWithoutAPrefixIsOnTheRight() {
        show(arabic)
        assertEquals(Rtl to Rtl, laidOut(arabic))
    }

    @Test
    fun aHebrewSubjectWithoutAPrefixIsOnTheRight() {
        show(hebrew)
        assertEquals(Rtl to Rtl, laidOut(hebrew))
    }

    @Test
    fun anArabicReplyIsOnTheRightAsBefore() {
        show("Re: $arabic")
        assertEquals(Rtl to Rtl, laidOut("Re: $arabic"))
    }

    @Test
    fun anEnglishSubjectStaysOnTheLeft() {
        show("Lunch on Friday")
        assertEquals(Ltr to Ltr, laidOut("Lunch on Friday"))
    }

    @Test
    fun aCompactArabicSubjectBeforeAnEnglishPreviewIsOnTheRight() {
        show(arabic, MailboxDensity.COMPACT, snippet = "See you then!")
        val line = "$arabic  \u2068See you then!\u2069"
        assertEquals(Rtl to Rtl, laidOut(line))
        // The preview is isolated, so its "!" resolves with "then", at its end, not at the RTL line's far left
        // (#3000 self-review). Robolectric draws no glyph boxes, so this checks the resolved run direction.
        assertEquals(Ltr, layout(line).getBidiRunDirection(line.lastIndexOf('!')))
    }

    @Test
    fun aCompactSubjectWithNothingStrongKeepsTheLayoutsSideBeforeAnArabicPreview() {
        // The preview after it on the line doesn't decide the subject's direction (#3000 self-review).
        show("2026", MailboxDensity.COMPACT, snippet = arabic)
        assertEquals(Ltr to Ltr, laidOut("2026  \u2068$arabic\u2069"))
    }

    @Test
    @Config(qualifiers = "ar")
    fun inAnRtlLayoutAReplyWithNothingStrongAfterItsPrefixStaysOnTheRight() {
        // "Re" is not the subject's direction (#1868): with nothing strong after it, the layout's (#3000 self-review).
        show("Re: 2026")
        assertEquals(Rtl to Rtl, laidOut("Re: 2026"))
    }

    @Test
    @Config(qualifiers = "ar")
    fun inAnRtlLayoutAnEnglishSubjectIsOnTheLeft() {
        show("Lunch on Friday")
        assertEquals(Ltr to Ltr, laidOut("Lunch on Friday"))
    }
}
