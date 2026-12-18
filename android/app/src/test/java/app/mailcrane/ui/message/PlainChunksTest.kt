package app.mailcrane.ui.message

import android.app.Application
import android.icu.text.BreakIterator
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.lang.Character.UnicodeScript
import java.util.Locale
import kotlin.random.Random

/**
 * #2250: a plain body is cut into pieces small enough to lay out quickly, with nothing lost and words kept whole.
 * Run on Robolectric for android.icu: its line breaker splits Thai into words by dictionary, as on a device; the
 * JVM's java.text one does not.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class PlainChunksTest {
    /** The properties every cut keeps, whatever the text. */
    private fun assertWellCut(
        text: String,
        maxChunk: Int = PLAIN_CHUNK_CHARS,
        proseMax: Int = PLAIN_PROSE_CHARS,
    ): List<String> {
        val chunks = chunkPlain(text, maxChunk, proseMax)
        assertEquals("joined, the pieces are the text", text, chunks.joinToString(""))
        if (text.isEmpty()) return chunks
        for ((i, chunk) in chunks.withIndex()) {
            // A piece holds at most maxChunk characters besides the line ending its paragraph ends with. Only a whole paragraph of words may be longer than a piece.
            val whole = (i == 0 || chunks[i - 1].endsWith('\n')) && (i == chunks.lastIndex || chunk.endsWith('\n'))
            val words = chunk.length <= proseMax && longestUnbroken(chunk) < maxChunk
            val content = chunk.removeSuffix("\n").removeSuffix("\r").length
            assertTrue("piece $i is ${chunk.length} long", content <= maxChunk || (whole && words))
            assertTrue("piece $i is empty", chunk.isNotEmpty())
            assertFalse("piece $i ends inside a surrogate pair", chunk.last().isHighSurrogate())
            assertFalse("piece $i starts inside a surrogate pair", chunk.first().isLowSurrogate())
            // A blank line between paragraphs may be a piece of its own, but a cut never leaves a paragraph's line
            // ending alone, which would draw as an extra empty line.
            val continues = i > 0 && !chunks[i - 1].endsWith('\n')
            assertFalse("piece $i is only a cut-off line ending", continues && (chunk == "\n" || chunk == "\r\n"))
        }
        // Whole paragraphs are packed together, so the count is bounded by the length, not the number of lines.
        assertTrue("${chunks.size} pieces", chunks.size <= 2 * (text.length / maxChunk) + 2)
        return chunks
    }

    /** The longest run, in code points, with no space and no Chinese, Japanese or Thai character, where a line may break. */
    private fun longestUnbroken(chunk: String): Int {
        val spaceless = setOf(UnicodeScript.HAN, UnicodeScript.HIRAGANA, UnicodeScript.THAI)
        var longest = 0
        var run = 0
        // By code point, as the chunker counts: an emoji is one character of the run, not two.
        for (c in chunk.codePoints().toArray()) {
            val breaks = c == ' '.code || c == '\n'.code || c == '\r'.code || UnicodeScript.of(c) in spaceless
            run = if (breaks) 0 else run + 1
            longest = maxOf(longest, run)
        }
        return longest
    }

    private fun timed(block: () -> Unit): Long {
        val start = System.nanoTime()
        block()
        return (System.nanoTime() - start) / 1_000_000
    }

    @Test
    fun anOrdinaryBodyIsOnePiece() {
        val body = "Hi Ann,\n\nThe agenda is at https://example.org/agenda.\n\nBen"
        assertEquals(listOf(body), chunkPlain(body))
        assertEquals(listOf(""), chunkPlain(""))
        assertEquals(listOf("a"), chunkPlain("a"))
        assertEquals(listOf("\n"), chunkPlain("\n"))
    }

    @Test
    fun exactlyMaxChunkIsOnePieceAndOneMoreIsTwo() {
        val max = "a".repeat(PLAIN_CHUNK_CHARS)
        assertEquals(listOf(max), chunkPlain(max))
        assertEquals(2, assertWellCut(max + "a").size)
    }

    @Test
    fun aLongRunWithNoBreakIsCutHard() {
        val chunks = assertWellCut("a".repeat(200_000))
        assertEquals(100, chunks.size)
    }

    @Test
    fun aDottedRunIsCutAfterADot() {
        val text = "a.bb.bb.".repeat(25_000)
        val chunks = assertWellCut(text)
        for (chunk in chunks.dropLast(1)) assertTrue(chunk.endsWith('.'))
    }

    @Test
    fun base64OnOneLineIsCutAfterASlashOrHard() {
        val alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
        val random = Random(2250)
        assertWellCut(buildString { repeat(1_000_000) { append(alphabet[random.nextInt(alphabet.length)]) } })
    }

    @Test
    fun aWordIsNotSplitWhenTheParagraphHasSpaces() {
        val random = Random(7)
        val words = List(50_000) { "w" + "x".repeat(random.nextInt(1, 30)) }
        val text = words.joinToString(" ")
        val chunks = assertWellCut(text)
        // Each piece but the last ends at a space, so every word is whole in one piece.
        for (chunk in chunks.dropLast(1)) assertTrue(chunk.endsWith(' '))
        val address = "ann.example.long.name@sub.example.co.uk"
        for (chunk in assertWellCut(List(2_000) { address }.joinToString(" "))) {
            assertTrue(chunk.trim().split(' ').all { it == address })
        }
    }

    @Test
    fun manyShortLinesArePackedNotOnePerLine() {
        val text = "\n".repeat(100_000)
        val chunks = assertWellCut(text)
        assertTrue("${chunks.size} pieces", chunks.size <= text.length / PLAIN_CHUNK_CHARS + 1)
        val lines = "line\n".repeat(100_000)
        assertTrue(assertWellCut(lines).size <= lines.length / PLAIN_CHUNK_CHARS + 1)
    }

    @Test
    fun aShortParagraphAfterALongOneIsNotMergedIntoItsPieces() {
        val text = "a".repeat(5_000) + "\nnext\n"
        val chunks = assertWellCut(text)
        assertTrue(chunks.last() == "next\n")
        // The long paragraph's pieces end without a break until its last one, which carries its own "\n".
        assertTrue(chunks[chunks.size - 2].endsWith("a\n"))
    }

    @Test
    fun aParagraphOfExactlyMaxCharactersIsOnePieceWithItsLineEnding() {
        val line = "a".repeat(PLAIN_CHUNK_CHARS) + "\n"
        val chunks = assertWellCut((line + "\n").repeat(100))
        assertTrue(chunks.none { it == "a\n" })
        assertEquals(line, chunks.first())
        assertEquals(listOf(line, "b"), chunkPlain(line + "b"))
    }

    @Test
    fun anIsolateDoesNotSetTheDirectionButAnEmbeddingDoes() {
        val words = "words ".repeat(1_000)
        // "\u2067...\u2069" is a right-to-left isolate: the paragraph's first strong character is the Latin after it.
        assertEquals(false, continuedDirections(chunkPlain("\u2067مرحبا\u2069 $words", proseMax = 0)).first())
        // A right-to-left embedding counts as strong.
        assertEquals(true, continuedDirections(chunkPlain("\u202B$words", proseMax = 0)).first())
    }

    @Test
    fun aLineEndingIsNeverAPieceOfItsOwn() {
        for (ending in listOf("\n", "\r\n")) {
            for (extra in 1..3) {
                assertWellCut("a".repeat(PLAIN_CHUNK_CHARS - 1 + extra) + ending + "b")
                assertWellCut("a".repeat(2 * PLAIN_CHUNK_CHARS - 1 + extra) + ending)
            }
        }
    }

    @Test
    fun crlfTextKeepsEveryCharacter() {
        assertWellCut("line one\r\n".repeat(20_000))
        assertWellCut(("x".repeat(3_000) + "\r\n").repeat(50))
    }

    @Test
    fun aSurrogatePairIsNeverSplit() {
        // An emoji (two UTF-16 units) at every position across the cut.
        for (offset in 0..3) {
            assertWellCut("a".repeat(PLAIN_CHUNK_CHARS - offset) + "😀".repeat(10))
        }
        assertWellCut("😀".repeat(100_000))
        assertWellCut("😀".repeat(100_000), maxChunk = 5)
    }

    @Test
    fun aCombiningMarkStaysWithItsLetter() {
        // "e" and a combining acute accent, repeated: no piece starts with the accent.
        val text = "é".repeat(100_000)
        for (chunk in assertWellCut(text)) assertFalse(chunk.first() == '́')
        // A joined emoji sequence stays whole too.
        val family = "👩‍👧"
        for (chunk in assertWellCut(family.repeat(50_000))) assertTrue(chunk.startsWith("👩"))
    }

    @Test
    fun aParagraphOfWordsUnderTheProseLimitIsOnePiece() {
        // A paragraph a client sent as one unwrapped line: cut, it would break mid-sentence (#2250 review).
        val paragraph = "The quick brown fox jumps over the lazy dog. ".repeat(200) + "\n"
        val chunks = assertWellCut("a".repeat(2_500) + "\n" + paragraph + "end")
        assertTrue(paragraph in chunks)
        // Past the prose limit, or with a run of no spaces as long as a piece, it is cut as before.
        assertTrue(chunkPlain("The quick brown fox jumps over the lazy dog. ".repeat(600)).size > 1)
        val run = "x".repeat(PLAIN_CHUNK_CHARS) + " words".repeat(100)
        assertTrue(chunkPlain(run).size > 1)
    }

    @Test
    fun aChineseOrThaiParagraphUnderTheProseLimitIsOnePiece() {
        // Scripts written without spaces wrap between characters or words, so they lay out quickly too: an unwrapped
        // paragraph of them is not cut mid-sentence (#2250 review).
        val chinese = "我们明天上午十点在会议室见面，请准时到达。".repeat(250)
        val thai = "สวัสดีครับวันนี้อากาศดีมากเราจะไปเที่ยวทะเลกัน".repeat(120)
        for (paragraph in listOf(chinese, thai)) {
            assertTrue(paragraph.length in PLAIN_CHUNK_CHARS + 1..PLAIN_PROSE_CHARS)
            assertEquals(listOf(paragraph), chunkPlain(paragraph))
            val text = "a".repeat(2_500) + "\n" + paragraph + "\nend"
            assertTrue(paragraph + "\n" in assertWellCut(text))
        }
    }

    @Test
    fun aLongChineseParagraphIsCutWhereALineMayBreak() {
        // Past the prose limit it is cut, but where a line may break: never before a closing bracket or after an
        // opening one, as a cut at the window's end would sometimes do.
        val sentence = "他说「我们明天见」然后走了"
        for (offset in sentence.indices) {
            val text = "我".repeat(offset) + sentence.repeat(1_000)
            for ((i, chunk) in assertWellCut(text).withIndex()) {
                assertFalse("piece $i starts with a closing bracket", chunk.first() == '」')
                assertFalse("piece $i ends with an opening bracket", chunk.last() == '「')
            }
        }
    }

    @Test
    fun aRunOfThaiMarksIsCutLikeAnyUnbrokenRun() {
        // No line may break between a letter and its marks, so this is one unbroken run, not prose: it is cut.
        for (body in listOf("ก" + "\u0E31".repeat(9_000), "\u0E46".repeat(9_000))) {
            val chunks = assertWellCut(body)
            assertTrue("${chunks.size} pieces", chunks.size >= 5)
            for (chunk in chunks) assertTrue(chunk.length <= PLAIN_CHUNK_CHARS)
        }
    }

    @Test
    fun aLongThaiParagraphIsCutBetweenWords() {
        // Past the prose limit, every cut is where the line breaker, reading the whole text, would break a line:
        // never inside a word the window's end falls in.
        val sentence = "สวัสดีครับวันนี้อากาศดีมากเราจะไปเที่ยวทะเลกัน"
        for (offset in 0..12) {
            val text = "ก".repeat(offset) + sentence.repeat(400)
            val lines = BreakIterator.getLineInstance(Locale.getDefault())
            lines.setText(text)
            var at = 0
            for (chunk in assertWellCut(text).dropLast(1)) {
                at += chunk.length
                assertTrue("a cut at $at, offset $offset, inside a word", lines.isBoundary(at))
            }
        }
    }

    @Test
    fun anEmojiModifierOrFlagIsNotCutFromItsBase() {
        // A thumbs up with a skin tone: two surrogate pairs that are one picture.
        for (offset in 0..3) {
            val toned = "a".repeat(offset) + "👍🏽".repeat(2_000)
            for (chunk in assertWellCut(toned)) assertFalse(chunk.codePointAt(0) in 0x1F3FB..0x1F3FF)
        }
        // Flags are pairs of regional indicators: a piece always starts on the first of a pair.
        for (offset in 0..3) {
            val flags = "a".repeat(offset) + "🇬🇧".repeat(2_000)
            var at = 0
            for (chunk in assertWellCut(flags)) {
                val indicators = flags.substring(0, at).count { it == '\uD83C' }
                assertEquals("piece at $at starts mid-flag", 0, indicators % 2)
                at += chunk.length
            }
        }
    }

    @Test
    fun aSoftCutDoesNotLeaveAMarkAtTheStartOfAPiece() {
        // After a "." or a space, a combining mark belongs to it: the cut goes elsewhere.
        val dotted = "abc.\u0301".repeat(1_000)
        for (chunk in assertWellCut(dotted)) assertFalse(chunk.first() == '\u0301')
        val spaced = "abc \u0301".repeat(1_000)
        for (chunk in assertWellCut(spaced, proseMax = 0)) assertFalse(chunk.first() == '\u0301')
        // A supplementary combining mark (two UTF-16 units) is read as one.
        val supplementary = "a\uD804\uDCB9".repeat(2_000)
        for (chunk in assertWellCut(supplementary)) assertFalse(chunk.codePointAt(0) == 0x110B9)
    }

    @Test
    fun randomTextKeepsEveryProperty() {
        val random = Random(42)
        val pieces = listOf("a", "b ", ".", "/", "\n", "\r\n", "😀", "é", "م", " ", "x".repeat(50))
        repeat(200) {
            val max = random.nextInt(4, 120)
            val text = buildString { repeat(random.nextInt(0, 2_000)) { append(pieces[random.nextInt(pieces.size)]) } }
            assertWellCut(text, max, proseMax = 3 * max)
        }
    }

    @Test(timeout = 60_000)
    fun aMillionCharactersAreCutInLinearTime() {
        chunkPlain("warm up ".repeat(1_000))
        for (text in listOf("a".repeat(1_000_000), "a.bb.bb.".repeat(125_000), ".".repeat(1_000_000))) {
            val ms = timed { chunkPlain(text) }
            assertTrue("$ms ms", ms < 5_000)
        }
        assertTrue(timed { chunkPlain("é".repeat(500_000)) } < 5_000)
    }

    @Test
    fun aPieceOfACutParagraphTakesTheParagraphsDirection() {
        val arabic = "مرحبا "
        // A right-to-left paragraph cut where a piece starts with Latin and digits: every piece is right-to-left.
        val rtl = arabic.repeat(1_000) + "Latin 123 ".repeat(1_000) + arabic.repeat(1_000) + "\n"
        val ltr = "English 42 ".repeat(1_000) + "\n"
        val short = "م\n"
        val chunks = assertWellCut(rtl + ltr + short)
        val directions = continuedDirections(chunks)
        val rtlPieces = chunkPlain(rtl).size
        val ltrPieces = chunkPlain(ltr).size
        assertTrue(rtlPieces > 1 && ltrPieces > 1)
        assertEquals(List(rtlPieces) { true }, directions.take(rtlPieces))
        assertEquals(List(ltrPieces) { false }, directions.drop(rtlPieces).take(ltrPieces))
        // A paragraph in one piece takes its own direction, as before (#1344).
        assertNull(directions.last())
    }

    @Test
    fun aCutParagraphWithNoStrongCharacterIsLeftToTheDefault() {
        val directions = continuedDirections(chunkPlain("1234 ".repeat(3_000)))
        assertTrue(directions.size > 1)
        assertTrue(directions.all { it == null })
    }

    @Test
    fun theShownCountStopsAtTheCapAndShowsAtLeastOnePiece() {
        val chunks = chunkPlain("a".repeat(250_000))
        assertEquals(125, chunks.size)
        assertEquals(100, shownChunkCount(chunks, PLAIN_SHOWN_CHARS))
        assertEquals(125, shownChunkCount(chunks, 2 * PLAIN_SHOWN_CHARS))
        assertEquals(1, shownChunkCount(chunks, 1))
    }
}
