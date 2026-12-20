package app.mailcrane.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.CharBuffer
import java.nio.charset.CodingErrorAction

/** #2559: text from another app that UniFFI's UTF-8 encoder would throw on. */
class Utf16Test {
    private fun encodes(text: String): Boolean =
        runCatching {
            Charsets.UTF_8
                .newEncoder()
                .onMalformedInput(CodingErrorAction.REPORT)
                .encode(CharBuffer.wrap(text))
        }.isSuccess

    @Test
    fun aPairIsWellFormedAndALoneHalfIsNot() {
        assertTrue(isWellFormedUtf16(""))
        assertTrue(isWellFormedUtf16("a\uD83D\uDE00b"))
        assertFalse(isWellFormedUtf16("\uD800"))
        assertFalse(isWellFormedUtf16("a\uDC00b"))
        assertFalse(isWellFormedUtf16("\uDE00\uD83D"))
        assertFalse(isWellFormedUtf16("\uD83D\uD83D\uDE00"))
    }

    @Test
    fun eachLoneHalfBecomesAReplacementCharacterAndThePairsStay() {
        val clean = "a\uD83D\uDE00b"
        assertSame(clean, wellFormedUtf16(clean))
        assertEquals("\uFFFD", wellFormedUtf16("\uD800"))
        assertEquals("a\uFFFDb", wellFormedUtf16("a\uDC00b"))
        assertEquals("\uFFFD\uFFFD", wellFormedUtf16("\uDE00\uD83D"))
        assertEquals("\uFFFD\uD83D\uDE00x\uFFFD", wellFormedUtf16("\uD83D\uD83D\uDE00x\uDBFF"))
        for (raw in listOf("\uD800", "a\uDC00b", "\uDE00\uD83D", "\uD83D\uD83D\uDE00x\uDBFF")) {
            assertFalse(raw, encodes(raw))
            assertTrue(raw, encodes(wellFormedUtf16(raw)))
        }
    }

    private val bad = "x\uDC00"
    private val fixed = "x\uFFFD"

    /** #2571: every field Compose hands the core on draft save, send, queue or schedule. */
    @Test
    fun aDraftIsWellFormedInEveryTypedField() {
        val span = RichSpan(bad, bold = false, italic = false, link = "https://example.org/$bad")
        val cleanSpan = RichSpan(fixed, bold = false, italic = false, link = "https://example.org/$fixed")
        val draft =
            ComposeDraft(
                1,
                listOf(bad, "bob@example.net"),
                listOf(bad),
                listOf(bad),
                bad,
                bad,
                rich =
                    RichDoc(
                        listOf(
                            RichBlock.Paragraph(listOf(span)),
                            RichBlock.BulletList(listOf(listOf(span))),
                            RichBlock.NumberedList(listOf(listOf(span))),
                        ),
                    ),
                priority = Priority.NORMAL,
            )
        val clean = draft.wellFormed()
        assertEquals(listOf(fixed, "bob@example.net"), clean.to)
        assertEquals(listOf(fixed), clean.cc)
        assertEquals(listOf(fixed), clean.bcc)
        assertEquals(fixed, clean.subject)
        assertEquals(fixed, clean.bodyText)
        assertEquals(
            RichDoc(
                listOf(
                    RichBlock.Paragraph(listOf(cleanSpan)),
                    RichBlock.BulletList(listOf(listOf(cleanSpan))),
                    RichBlock.NumberedList(listOf(listOf(cleanSpan))),
                ),
            ),
            clean.rich,
        )
    }

    /** #2580: a rule's name and condition text, saved or previewed. */
    @Test
    fun aRuleIsWellFormedInItsNameAndConditions() {
        val rule =
            RuleInput(
                accountId = null,
                name = bad,
                enabled = true,
                matchAll = true,
                stopProcessing = false,
                conditions =
                    listOf(
                        RuleConditionInfo.From(bad),
                        RuleConditionInfo.ToOrCc(bad),
                        RuleConditionInfo.Subject(bad),
                        RuleConditionInfo.ListId(bad),
                        RuleConditionInfo.HasAttachment,
                        RuleConditionInfo.OlderThanDays(3u),
                    ),
                actions = listOf(RuleActionInfo.Flag),
            )
        assertEquals(
            rule.copy(
                name = fixed,
                conditions =
                    listOf(
                        RuleConditionInfo.From(fixed),
                        RuleConditionInfo.ToOrCc(fixed),
                        RuleConditionInfo.Subject(fixed),
                        RuleConditionInfo.ListId(fixed),
                        RuleConditionInfo.HasAttachment,
                        RuleConditionInfo.OlderThanDays(3u),
                    ),
            ),
            rule.wellFormed(),
        )
    }
}
