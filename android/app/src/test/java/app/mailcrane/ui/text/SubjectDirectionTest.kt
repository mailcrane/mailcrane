package app.mailcrane.ui.text

import android.app.Application
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.style.ResolvedTextDirection
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.unit.LayoutDirection
import app.mailcrane.core.MessageAddress
import app.mailcrane.core.MessageBody
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.ui.compose.ComposeUiState
import app.mailcrane.ui.compose.SubjectField
import app.mailcrane.ui.message.Headers
import app.mailcrane.ui.messagelist.MessageRow
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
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
 * #1868: a reply or forward prefix doesn't set a subject's direction. Taken from the first strong character, "Re: "
 * made an Arabic subject read left to right in the list, the reader and compose. The direction checked is the one
 * Compose measured, under a left-to-right layout.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class, qualifiers = "en-rGB")
class SubjectDirectionTest {
    @get:Rule
    val compose = createComposeRule()

    private val arabic = "اجتماع الغد في المكتب"
    private val reply = "Re: $arabic"

    private val zone = ZoneId.of("Europe/London")
    private val now = ZonedDateTime.of(LocalDateTime.of(2026, 12, 25, 9, 0), zone)

    private val summary =
        MessageSummary(
            priority = Priority.NORMAL,
            id = 1,
            fromName = "Ana",
            fromAddr = "ana@example.org",
            subject = reply,
            snippet = "",
            date = now.minusHours(1).toEpochSecond(),
            isSeen = true,
            isFlagged = false,
            hasAttachments = false,
            accountId = 1,
            accountColor = 0u,
        )

    @Test
    fun aPrefixIsLeftOutOfTheDirection() {
        assertEquals(TextDirection.Rtl, subjectDirection(reply))
        assertEquals(TextDirection.Rtl, subjectDirection("Fwd: RE:  $arabic"))
        assertEquals(TextDirection.Rtl, subjectDirection("fw:$arabic"))
        assertEquals(TextDirection.Ltr, subjectDirection("Re: Lunch $arabic"))
        // A digit or a mark after the prefix is not strong: the Arabic after it decides.
        assertEquals(TextDirection.Rtl, subjectDirection("Re: 3 $arabic"))
        // A counted prefix, and one led by a mark the sender's client added (LRM, RLM).
        assertEquals(TextDirection.Rtl, subjectDirection("Re[2]: $arabic"))
        assertEquals(TextDirection.Rtl, subjectDirection("Re(3): $arabic"))
        assertEquals(TextDirection.Rtl, subjectDirection("\u200ERe: $arabic"))
        assertEquals(TextDirection.Rtl, subjectDirection("\u200FFwd: $arabic"))
        // Every word of the core's threading list (threading/links.rs PREFIXES), as a German, Swedish or Turkish
        // client writes them (#2985 review).
        val words = "AW WG SV VS Antw TR RIF R RES ENC ODP PD YNT ATB".split(' ')
        for (word in words) {
            assertEquals(word, TextDirection.Rtl, subjectDirection("$word: $arabic"))
        }
        assertEquals(TextDirection.Rtl, subjectDirection("AW: Re [2]: $arabic"))
    }

    @Test
    fun theFirstStrongCharacterIsFoundAsP2FindsIt() {
        // A letter outside the BMP counts: MATHEMATICAL BOLD CAPITAL B (L), ADLAM CAPITAL LETTER ALIF (R).
        assertEquals(TextDirection.Ltr, subjectDirection("Re: \uD835\uDC01old $arabic"))
        assertEquals(TextDirection.Rtl, subjectDirection("Re: \uD83A\uDD00"))
        // What is inside an isolate doesn't count; an unmatched PDI is ignored.
        assertEquals(TextDirection.Rtl, subjectDirection("Re: \u2066ACME\u2069 $arabic"))
        assertEquals(TextDirection.Rtl, subjectDirection("Re: \u2068\u2067x\u2069y\u2069 $arabic"))
        assertEquals(TextDirection.Ltr, subjectDirection("Re: \u2069Lunch"))
        assertNull(subjectDirection("Re: \u2066ACME"))
    }

    @Test
    fun withoutAPrefixTheTextKeepsItsDirection() {
        assertNull(subjectDirection(arabic))
        assertNull(subjectDirection("Lunch"))
        // "Re" not followed by a colon is a word, not a prefix.
        assertNull(subjectDirection("Rent $arabic"))
        // Nothing strong after the prefix.
        assertNull(subjectDirection("Re: 123"))
        // A word that only starts like a prefix is the subject itself, colon or not.
        assertNull(subjectDirection("Rent: $arabic"))
        assertNull(subjectDirection(""))
    }

    @Test
    fun aRowSubjectTakesItsOwnDirectionWithOrWithoutAPrefix() {
        // #3000: without a prefix, the subject's own first strong character, not the layout.
        assertEquals(TextDirection.Rtl, rowSubjectDirection(arabic))
        assertEquals(TextDirection.Ltr, rowSubjectDirection("Lunch"))
        assertEquals(TextDirection.Ltr, rowSubjectDirection("Rent $arabic"))
        assertEquals(TextDirection.Rtl, rowSubjectDirection("2026 $arabic"))
        assertEquals(TextDirection.Rtl, rowSubjectDirection("\u2066ACME\u2069 $arabic"))
        // With a prefix, as subjectDirection: "Re" never decides it (#1868).
        assertEquals(TextDirection.Rtl, rowSubjectDirection("Re: $arabic"))
        // Nothing strong: the row keeps the layout's direction.
        assertNull(rowSubjectDirection("Re: 2026"))
        assertNull(rowSubjectDirection("2026"))
        assertNull(rowSubjectDirection(""))
    }

    @Test
    fun aReplyToAnArabicSubjectIsRightToLeftInTheList() {
        show { MessageRow(message = summary, now = now, locale = Locale.UK) }
        assertEquals(ResolvedTextDirection.Rtl, direction(compose.onNodeWithText(reply, useUnmergedTree = true)))
    }

    @Test
    fun aReplyToAnArabicSubjectIsRightToLeftInTheReader() {
        val detail =
            MessageDetail(
                priority = Priority.NORMAL,
                id = 1,
                folderId = 7,
                from = MessageAddress("Ana", "ana@example.org"),
                to = listOf(MessageAddress("Me", "me@example.org")),
                cc = emptyList(),
                date = summary.date,
                subject = reply,
                isSeen = true,
                isFlagged = false,
                body = MessageBody.Plain("Hi", quoted = null),
                attachments = emptyList(),
            )
        show { Headers(message = detail, expanded = false, onToggle = {}) }
        assertEquals(ResolvedTextDirection.Rtl, direction(compose.onNodeWithText(reply, useUnmergedTree = true)))
    }

    @Test
    fun aReplyToAnArabicSubjectIsRightToLeftInCompose() {
        val state = ComposeUiState(subject = reply, subjectRevision = 1)
        show {
            SubjectField(
                state = state,
                onSubjectChange = { _, _ -> },
                enabled = true,
                colors = TextFieldDefaults.colors(),
            )
        }
        assertEquals(ResolvedTextDirection.Rtl, direction(compose.onNodeWithTag("compose-subject")))
    }

    private fun show(content: @Composable () -> Unit) {
        compose.setContent {
            MailcraneTheme {
                CompositionLocalProvider(LocalLayoutDirection provides LayoutDirection.Ltr) { content() }
            }
        }
        compose.waitForIdle()
    }

    private fun direction(node: SemanticsNodeInteraction): ResolvedTextDirection {
        val results = mutableListOf<TextLayoutResult>()
        node
            .fetchSemanticsNode()
            .config[SemanticsActions.GetTextLayoutResult]
            .action!!
            .invoke(results)
        return results.first().getParagraphDirection(0)
    }
}
