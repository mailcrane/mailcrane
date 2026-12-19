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
}
