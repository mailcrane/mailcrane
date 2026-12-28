package app.mailcrane.ui.message

import android.app.Application
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * #1867: a plain body's lines take the direction of their block (a paragraph of hard-wrapped lines), from the block's
 * first strong character (UAX #9 P2). The expected directions are written by hand from the language of each block's
 * first letter, not computed with the function under test. Robolectric for [chunkPlain]'s line breaker.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class PlainBlocksTest {
    private val arabic1 = "مرحبا، هذه رسالة تجريبية مكتوبة باللغة العربية"
    private val latinFirst = "Mailcrane لكي نتحقق من أن كل سطر يبقى من اليمين"
    private val digitFirst = "2026 اليسار حتى عندما يبدأ السطر برقم."
    private val english1 = "This English paragraph stays left to right, even"
    private val arabicFirst = "عربي is an Arabic word at the start of this line."
    private val hebrew = "זהו טקסט לדוגמה"

    /** The direction each line of [text] is laid out in: its block's when the block sets one, else null (Content). */
    private fun lineDirections(text: String): List<Boolean?> {
        val blocks = plainBlocks(text)
        val out = mutableListOf<Boolean?>()
        var start = 0
        for (line in text.split('\n')) {
            val block = blocks.firstOrNull { start >= it.start && start <= it.end && line.isNotBlank() }
            out += block?.rtl
            start += line.length + 1
        }
        return out
    }

    @Test
    fun aHardWrappedArabicParagraphIsRightToLeftOnEveryLine() {
        val text = listOf(arabic1, latinFirst, digitFirst).joinToString("\n")
        assertEquals(listOf(true, true, true), lineDirections(text))
        assertTrue(plainBlocks(text).single().needsDirection)
    }

    @Test
    fun anEnglishParagraphWhoseLineStartsWithArabicIsLeftToRight() {
        val text = listOf(english1, arabicFirst).joinToString("\n")
        assertEquals(listOf(false, false), lineDirections(text))
        assertTrue(plainBlocks(text).single().needsDirection)
    }

    @Test
    fun blocksSeparatedByABlankLineTakeTheirOwnDirections() {
        val text = listOf(arabic1, latinFirst, "", english1, arabicFirst).joinToString("\n")
        assertEquals(listOf(true, true, null, false, false), lineDirections(text))
        // CRLF and a blank line of spaces separate blocks too.
        val crlf = listOf(arabic1, latinFirst, "  \t\r", english1, arabicFirst).joinToString("\r\n")
        assertEquals(listOf(true, true, null, false, false), lineDirections(crlf))
        assertEquals(2, plainBlocks(crlf).size)
    }

    @Test
    fun neutralLinesTakeTheBlocksDirection() {
        // Digits and punctuation have no strong character of their own, and a URL's Latin letters would make its line
        // left to right on its own: all three take the Arabic block's direction.
        val dates = "2026-12-25 10:00 / 2026-12-26 11:00"
        val url = "https://example.org/mailcrane/issues/1867"
        val text = listOf(dates, arabic1, url, "12345", "> 42").joinToString("\n")
        // The quote markers start a block of their own (another quote depth), with no strong character: Content.
        assertEquals(listOf(true, true, true, true, null), lineDirections(text))
        val blocks = plainBlocks(text)
        assertEquals(2, blocks.size)
        assertFalse(blocks[1].needsDirection)
    }

    @Test
    fun aBlockWithNoStrongCharacterStaysContent() {
        val blocks = plainBlocks("1234567890 1234567890 1234567890\n456 - 789")
        assertEquals(null, blocks.single().rtl)
        assertFalse(blocks.single().needsDirection)
    }

    @Test
    fun aQuoteIsDecidedByItsTextAfterTheMarkers() {
        // The English attribution doesn't decide the Arabic quote below it: a change of quote depth starts a block.
        val text = listOf("On Monday, Ann wrote:", "> $arabic1", "> $latinFirst", ">> $english1", ">> $arabicFirst")
        assertEquals(listOf(false, true, true, false, false), lineDirections(text.joinToString("\n")))
    }

    @Test
    fun theSignatureDelimiterStartsABlock() {
        val text = listOf(arabic1, "-- ", "Ann Example", "example.org").joinToString("\n")
        assertEquals(listOf(true, false, false, false), lineDirections(text))
    }

    @Test
    fun textInsideAnIsolateIsSkipped() {
        // UAX #9 P2: the Latin name inside FSI..PDI doesn't count, so the block is Hebrew's.
        val text = "\u2068Ann\u2069 $hebrew $hebrew\nAnn"
        assertEquals(listOf(true, true), lineDirections(text))
    }

    @Test
    fun aSurrogatePairAtTheStartIsReadAsOneCharacter() {
        // U+10900 PHOENICIAN LETTER ALF, a supplementary-plane right-to-left letter, then a combining mark. The short
        // line ends with a soft line break, so the next continues it: one Latin word, which a wrapped line can be.
        val text = "\uD802\uDD00\u0301 x \nLatin"
        assertEquals(listOf(true, true), lineDirections(text))
    }

    @Test
    fun aShortLineEndsItsParagraph() {
        // A notice in two languages, a sentence a line: each line keeps its own direction (#1344).
        val text = "Office closed on Friday.\nالمكتب مغلق يوم الجمعة."
        assertEquals(listOf(false, true), lineDirections(text))
        assertTrue(plainBlocks(text).none { it.needsDirection })
        assertEquals(listOf<Boolean?>(null), plainPieces(text).directions)
    }

    @Test
    fun aLineInTheOtherScriptEndsItsParagraph() {
        // A notice in two languages, a sentence a line, each long enough to look wrapped: the translation holds no
        // strong character of the block's direction, so it starts a block of its own and keeps its direction (#1344).
        val english = "Your verification code is 123456 and expires soon."
        val arabic = "رمز التحقق الخاص بك هو 123456 وتنتهي صلاحيته قريبا."
        val text = "$english\n$arabic"
        assertEquals(listOf(false, true), lineDirections(text))
        assertTrue(plainBlocks(text).none { it.needsDirection })
        assertEquals(listOf<Boolean?>(null), plainPieces(text).directions)
        // An English sentence under an Arabic one too.
        val reversed = "$arabic1\n$english1"
        assertEquals(listOf(true, false), lineDirections(reversed))
        assertTrue(plainBlocks(reversed).none { it.needsDirection })
        // A translation that names a brand is still mostly in its own script.
        val brandedEnglish = "Your Mailcrane verification code is 123456, it expires soon."
        val branded = "$brandedEnglish\nرمز Mailcrane الخاص بك هو 123456 وتنتهي صلاحيته قريبا."
        assertEquals(listOf(false, true), lineDirections(branded))
        assertTrue(plainBlocks(branded).none { it.needsDirection })
    }

    @Test
    fun aLineWithOneWordOfTheOtherScriptStillJoins() {
        // A product name with its number, a name in an isolate before a word: one word of the other direction each,
        // as a wrapped line can hold, so the line takes the Arabic paragraph's direction.
        assertEquals(listOf(true, true), lineDirections("$arabic1\niPhone 15"))
        assertEquals(listOf(true, true), lineDirections("$arabic1\nMailcrane \u2014"))
        assertEquals(listOf(true, true), lineDirections("$arabic1\n\u2068Ann\u2069 Mailcrane"))
        // Two words all in the other script are read as a line of their own, which keeps its own direction as it did
        // before #1867: better than forcing a sentence of a two-language notice into the wrong one.
        assertEquals(listOf(true, false), lineDirections("$arabic1\nGoogle Chrome,"))
    }

    @Test
    fun aLineLongerThanAWrapEndsItsParagraph() {
        // Never hard-wrapped, even when it ends with a space: the next line is a paragraph of its own.
        val text = "${"مرحبا ".repeat(20)}\nEnglish after."
        assertEquals(listOf(true, false), lineDirections(text))
        // Nor does a long line join the wrapped line above it: an unwrapped English paragraph that names an Arabic
        // word, and a long link (one word, which a wrapped line could be), each under a line of an Arabic paragraph.
        val paragraph = "This English paragraph was sent without wrapping and mentions عربي once, ".repeat(6)
        val after = "$arabic1\n$paragraph"
        assertEquals(listOf(true, false), lineDirections(after))
        assertTrue(plainBlocks(after).none { it.needsDirection })
        val link = "https://example.org/${"a".repeat(PLAIN_WRAP_MAX)}"
        assertEquals(listOf(true, false), lineDirections("$arabic1\n$link"))
    }

    @Test
    fun aQuotedParagraphBreakEndsTheBlock() {
        val text = listOf("> $arabic1", ">", "> $english1", "> ", "> $latinFirst").joinToString("\n")
        assertEquals(listOf(true, null, false, null, false), lineDirections(text))
        assertEquals(listOf<Boolean?>(null), plainPieces(text).directions)
    }

    @Test
    fun anOrdinaryBodyIsCutAsBefore() {
        val text = "Hello Ann,\n\nThanks for the notes.\nSee you on Monday.\n"
        val cut = plainPieces(text)
        assertEquals(listOf(text), cut.pieces)
        assertEquals(listOf<Boolean?>(null), cut.directions)
        // Nor is a body whose every line agrees with its block on its own.
        val agreed = "$arabic1\n${digitFirst.removePrefix("2026 ")}"
        assertFalse(plainBlocks(agreed).single().needsDirection)
        assertEquals(listOf<Boolean?>(null), plainPieces(agreed).directions)
    }

    @Test
    fun aBlockThatNeedsItsDirectionIsAPieceOfItsOwn() {
        val text = listOf(arabic1, latinFirst, "", english1, arabicFirst, "", "12", "", english1, "").joinToString("\n")
        val cut = plainPieces(text)
        // The copy holds exactly the text: nothing is added between the pieces.
        assertEquals(text, cut.pieces.joinToString(""))
        assertEquals(
            listOf("$arabic1\n$latinFirst\n\n", "$english1\n$arabicFirst\n\n", "12\n\n$english1\n"),
            cut.pieces,
        )
        // The digits-only block takes its own direction, and the English block after it agrees with its own anyway.
        assertEquals(listOf(true, false, null), cut.directions)
    }

    @Test
    fun blocksOfOneDirectionShareAPiece() {
        // Two right-to-left blocks, the second needing it, and an Arabic one-liner between: one piece, right to left.
        val text = listOf(arabic1, latinFirst, "", arabic1, "", hebrew, digitFirst).joinToString("\n")
        val cut = plainPieces(text)
        assertEquals(listOf(text), cut.pieces)
        assertEquals(listOf<Boolean?>(true), cut.directions)
    }

    @Test
    fun aLongBlockKeepsItsCutsAndItsDirection() {
        // A block over the size of one Text is still cut for size (#2250); every piece takes the block's direction.
        val text = "$arabic1\n${"Mailcrane $latinFirst\n".repeat(200)}"
        val cut = plainPieces(text, chunkPlain(text, maxChunk = 1_000))
        assertEquals(text, cut.pieces.joinToString(""))
        assertTrue(cut.pieces.size > 1)
        assertTrue(cut.directions.all { it == true })
    }

    @Test
    fun aHostileBodyOfAlternatingBlocksFallsBackToTheLines() {
        // Every block needs its direction and the next one takes the other: one piece each, until the cap.
        val pair = "$arabic1\n1\n\n$english1\n1\n\n"
        val text = pair.repeat(PLAIN_DIRECTED_PIECES)
        val cut = plainPieces(text)
        assertEquals(chunkPlain(text), cut.pieces)
        assertEquals(text, cut.pieces.joinToString(""))
        // Under the cap, each block is a piece.
        val few = pair.repeat(3)
        assertEquals(List(3) { listOf(true, false) }.flatten(), plainPieces(few).directions)
    }

    @Test
    fun manyBlocksAreReadInLinearTime() {
        // 100,000 one-line blocks, and one block of about a megabyte: both read in one pass.
        val many = "$arabic1\n\n".repeat(100_000)
        assertEquals(100_000, plainBlocks(many).size)
        val one = "$arabic1\n$latinFirst\n".repeat(10_000)
        val block = plainBlocks(one).single()
        assertEquals(true, block.rtl)
        assertEquals(one.length - 1, block.end)
    }
}
