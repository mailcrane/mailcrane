package app.mailcrane.ui.message

import android.icu.text.BreakIterator
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.saveable.Saver
import java.text.StringCharacterIterator
import java.util.Locale

/**
 * The most characters one `Text` of a plain body holds (#2250). A single paragraph with no break opportunity is
 * measured as one unit, at a cost far above linear in its length: 200,000 characters on one line froze the reader
 * for 15 to 39 s on the emulator. Cut into pieces this size, each piece lays out quickly.
 */
internal const val PLAIN_CHUNK_CHARS = 2_000

/**
 * How many characters of a plain body are composed before a "Show the rest" button (#2250), and how many more each
 * tap shows. Even cut into pieces, the core's 1,000,000 characters would be 500 `Text`s measured in one frame.
 */
internal const val PLAIN_SHOWN_CHARS = 200_000

/**
 * The longest paragraph of ordinary words kept in one `Text` although it is over [PLAIN_CHUNK_CHARS] (#2250 review).
 * Pieces are separate `Text`s, so a cut ends a line short and the next piece starts a new one: a mid-sentence break
 * in prose a client sent as one unwrapped line. Text that wraps at spaces, or between the characters of a script
 * written without them (Chinese, Japanese, Thai: see [breaksWithoutSpaces]), lays out in about linear time, so such
 * a paragraph is cut only past this length; a run with no break longer than a piece is what froze, and is always cut.
 */
internal const val PLAIN_PROSE_CHARS = 10_000

/** How far back from the window's end a cut looks for a better place: the final quarter of the window. */
private const val SOFT_CUT_SHARE = 4

/**
 * How far past a cut window the line breaker reads (#2250 review): Thai, Lao, Khmer and Myanmar are split into words
 * by a dictionary, which needs the rest of a word the window's end falls in, or it finds a break inside that word.
 */
private const val LINE_BREAK_LOOKAHEAD = 64

/** At a hard cut, how many characters back it may step so as not to split a character from its marks. */
private const val HARD_CUT_STEP_BACK = 32

/**
 * Where a cut may go when a long paragraph has no line break opportunity near the window's end: after one of these.
 * The CJK full stop and commas are there too, should the line breaker find nothing.
 */
private const val CUT_AFTER = "/-_.,?\u3002\uFF0C\u3001\uFF0E"

/**
 * How many characters of message [messageId]'s plain body, and of its quoted part, are shown (#2250 QA). Held above
 * the body, in the reader's view model: a rotation or a font scale change reads the message again through the loading
 * state, which takes the body out of the composition, and anything it remembered with it. Keyed by the message, so
 * another message opens at [PLAIN_SHOWN_CHARS].
 */
@Immutable
data class PlainShown(
    val messageId: Long = 0,
    val body: Int = PLAIN_SHOWN_CHARS,
    val quoted: Int = PLAIN_SHOWN_CHARS,
) {
    /** These counts if they are message [id]'s, else that message's first page. */
    fun of(id: Long): PlainShown = if (id == messageId) this else PlainShown(id)

    /** One more page of message [id]'s body, or of its quoted part. */
    fun more(
        id: Long,
        quoted: Boolean,
    ): PlainShown {
        val now = of(id)
        return if (quoted) {
            now.copy(quoted = now.quoted + PLAIN_SHOWN_CHARS)
        } else {
            now.copy(body = now.body + PLAIN_SHOWN_CHARS)
        }
    }

    /** As saved state: a SavedStateHandle and a Bundle both hold a LongArray. */
    fun toLongArray(): LongArray = longArrayOf(messageId, body.toLong(), quoted.toLong())

    companion object {
        /** Read back from [toLongArray]; the first page for anything else. */
        fun from(saved: LongArray?): PlainShown =
            if (saved == null || saved.size != 3) {
                PlainShown()
            } else {
                PlainShown(saved[0], saved[1].toInt(), saved[2].toInt())
            }

        val Saver: Saver<PlainShown, LongArray> = Saver({ it.toLongArray() }, { from(it) })
    }
}

/**
 * [text] cut into pieces of at most [maxChunk] characters, for one `Text` each (#2250). Joined, the pieces are
 * exactly [text]: nothing is dropped, added or trimmed.
 *
 * - The text is read as paragraphs, each with its `\n`, and whole paragraphs are packed into one piece up to
 *   [maxChunk], so a text of many short lines makes about `length / maxChunk` pieces, not one per line, and a text
 *   no longer than [maxChunk] is one piece: an ordinary message renders as before.
 * - A paragraph longer than [maxChunk] starts a piece of its own and is cut: after the last whitespace in the final
 *   quarter of the window, so a word under that length is not split; else at the last line break opportunity there
 *   (ICU's line [BreakIterator], which Android's own text layout uses: between Chinese or Japanese characters, between Thai words); else after
 *   the last of [CUT_AFTER] there;
 *   else at the window's end, stepped back so as not to land between the halves of a surrogate pair or before a
 *   combining mark, joiner, modifier or variation selector. Its pieces hold that paragraph only (see
 *   [continuedDirections]).
 * - Except a paragraph of at most [proseMax] characters with no run of [maxChunk] or more characters without a
 *   break (a space, or a character of a script written without spaces): it wraps quickly, so it stays one piece
 *   rather than show a break mid-sentence.
 *
 * Linear in the length, no regex: the line breaker reads only paragraphs of at most [proseMax] characters, and a
 * cut's window plus [LINE_BREAK_LOOKAHEAD], and only where they hold a character of a script written without spaces.
 */
internal fun chunkPlain(
    text: String,
    maxChunk: Int = PLAIN_CHUNK_CHARS,
    proseMax: Int = PLAIN_PROSE_CHARS,
): List<String> {
    // Four at least, so a hard cut can step back over a surrogate pair, and leave a character before a line ending,
    // and still move forward.
    val max = maxChunk.coerceAtLeast(4)
    if (text.length <= max) return listOf(text)
    val chunks = ArrayList<String>(text.length / max + 2)
    val lines = BreakIterator.getLineInstance(Locale.getDefault())
    var chunkStart = 0
    var pos = 0
    while (pos < text.length) {
        val newline = text.indexOf('\n', pos)
        val paragraphEnd = if (newline < 0) text.length else newline + 1
        // The paragraph's text without its line ending. Its pieces are measured by it, so the last one holds up to
        // [max] characters plus the line ending, and none is only "\n" or "\r\n", which would draw as an empty line.
        var contentEnd = paragraphEnd
        if (contentEnd > pos && text[contentEnd - 1] == '\n') contentEnd--
        if (contentEnd > pos && text[contentEnd - 1] == '\r') contentEnd--
        if (contentEnd - pos > max) {
            if (chunkStart < pos) chunks += text.substring(chunkStart, pos)
            if (paragraphEnd - pos <= proseMax && longestRun(text, pos, paragraphEnd, lines) < max) {
                chunks += text.substring(pos, paragraphEnd)
                chunkStart = paragraphEnd
                pos = paragraphEnd
                continue
            }
            var start = pos
            while (contentEnd - start > max) {
                // start + max < contentEnd <= text.length, so every index cutPoint reads is in the text.
                val cut = cutPoint(text, start, start + max, contentEnd, lines)
                chunks += text.substring(start, cut)
                start = cut
            }
            chunks += text.substring(start, paragraphEnd)
            chunkStart = paragraphEnd
        } else if (paragraphEnd - chunkStart > max && chunkStart < pos) {
            chunks += text.substring(chunkStart, pos)
            chunkStart = pos
        }
        pos = paragraphEnd
    }
    if (chunkStart < text.length) chunks += text.substring(chunkStart)
    return chunks
}

/**
 * The longest run in [text] from [start] to [end] with no place a line may break (#2250 review). For text of spaced
 * scripts that is the longest run without whitespace. Where the paragraph holds a character of a script written
 * without spaces, it is the longest gap between the platform line breaker's break opportunities: a line breaks
 * between Chinese characters and between Thai words, but not between a letter and its marks, so a run of marks or
 * of letters no dictionary splits still counts as one run and is cut.
 */
private fun longestRun(
    text: String,
    start: Int,
    end: Int,
    lines: BreakIterator,
): Int {
    var longest = 0
    var run = 0
    var spaceless = false
    var i = start
    while (i < end) {
        val codePoint = text.codePointAt(i)
        if (breaksWithoutSpaces(codePoint)) spaceless = true
        run = if (Character.isWhitespace(codePoint)) 0 else run + 1
        if (run > longest) longest = run
        i += Character.charCount(codePoint)
    }
    if (!spaceless) return longest
    longest = 0
    lines.setText(StringCharacterIterator(text, start, end, start))
    var previous = lines.first()
    var next = lines.next()
    while (next != BreakIterator.DONE) {
        if (next - previous > longest) longest = next - previous
        previous = next
        next = lines.next()
    }
    return longest
}

/**
 * Whether [codePoint] is of a script written without spaces, where a line breaks between characters (Chinese,
 * Japanese, Yi) or between words the platform's line breaker finds (Thai, Lao, Khmer, Myanmar). UAX #14 classes
 * ID and SA, by script.
 */
private fun breaksWithoutSpaces(codePoint: Int): Boolean =
    when (Character.UnicodeScript.of(codePoint)) {
        Character.UnicodeScript.HAN,
        Character.UnicodeScript.HIRAGANA,
        Character.UnicodeScript.KATAKANA,
        Character.UnicodeScript.YI,
        Character.UnicodeScript.THAI,
        Character.UnicodeScript.LAO,
        Character.UnicodeScript.KHMER,
        Character.UnicodeScript.MYANMAR,
        -> true
        else -> false
    }

/** Where to end the piece of [text] that starts at [start], given that the paragraph runs past [end]. */
private fun cutPoint(
    text: String,
    start: Int,
    end: Int,
    limit: Int,
    lines: BreakIterator,
): Int {
    val floor = end - (end - start) / SOFT_CUT_SHARE
    // A soft cut is skipped where the next character belongs with this one (a space or "." can carry a mark too).
    for (i in end - 1 downTo floor) if (text[i].isWhitespace() && !joinsPrevious(text, start, i + 1)) return i + 1
    lineBreak(text, start, floor, end, limit, lines)?.let { return it }
    for (i in end - 1 downTo floor) if (text[i] in CUT_AFTER && !joinsPrevious(text, start, i + 1)) return i + 1
    var cut = end
    val lowest = maxOf(start + 1, end - HARD_CUT_STEP_BACK)
    while (cut > lowest && joinsPrevious(text, start, cut)) cut--
    if (cut == lowest && joinsPrevious(text, start, cut)) {
        // A run of marks longer than the step back: only keep a surrogate pair whole.
        cut = end
        if (text[cut].isLowSurrogate() && text[cut - 1].isHighSurrogate()) cut--
    }
    return cut
}

/**
 * The last line break opportunity in [text] after [floor] and at most [end], by the platform's line breaker, or
 * null. Only a window holding a character of a script written without spaces is read: elsewhere the whitespace and
 * [CUT_AFTER] scans find the same places, without the breaker's cost. It reads from [start] to
 * [LINE_BREAK_LOOKAHEAD] past [end], at most to [limit] (the paragraph's end without its line ending, past [end]),
 * so a dictionary word the window's end falls in is seen whole, and a cut costs about the window's length.
 */
private fun lineBreak(
    text: String,
    start: Int,
    floor: Int,
    end: Int,
    limit: Int,
    lines: BreakIterator,
): Int? {
    var spaceless = false
    var i = floor
    while (i <= end && !spaceless) {
        val codePoint = text.codePointAt(i)
        spaceless = breaksWithoutSpaces(codePoint)
        i += Character.charCount(codePoint)
    }
    if (!spaceless) return null
    lines.setText(StringCharacterIterator(text, start, minOf(limit, end + LINE_BREAK_LOOKAHEAD), start))
    var at = lines.preceding(end + 1)
    while (at != BreakIterator.DONE && at > floor) {
        if (!joinsPrevious(text, start, at)) return at
        at = lines.previous()
    }
    return null
}

/**
 * Whether the character at [at] in [text] belongs with the one before it, so a cut must not go between them: the
 * halves of a surrogate pair, a joiner on either side, a variation selector, an emoji skin-tone modifier or tag, a
 * combining mark (supplementary ones too, read by code point), or the second regional indicator of a flag. [start]
 * is where the current piece starts, a place where no flag is open, for counting regional indicators. Callers keep
 * `start < at < text.length`, so the reads at [at] and before it are in the text (AGENTS.md §3; the random test in
 * PlainChunksTest checks it on arbitrary text).
 */
private fun joinsPrevious(
    text: String,
    start: Int,
    at: Int,
): Boolean {
    if (text[at].isLowSurrogate() && text[at - 1].isHighSurrogate()) return true
    val c = text.codePointAt(at)
    val before = text.codePointBefore(at)
    if (c == ZERO_WIDTH_JOINER || before == ZERO_WIDTH_JOINER) return true
    if (c in 0xFE00..0xFE0F || c in 0xE0100..0xE01EF) return true
    if (c in 0x1F3FB..0x1F3FF || c in 0xE0020..0xE007F) return true
    if (isRegionalIndicator(c) && isRegionalIndicator(before)) return regionalIndicatorsBefore(text, start, at) % 2 == 1
    val type = Character.getType(c).toByte()
    return type == Character.NON_SPACING_MARK ||
        type == Character.ENCLOSING_MARK ||
        type == Character.COMBINING_SPACING_MARK
}

private fun isRegionalIndicator(codePoint: Int) = codePoint in 0x1F1E6..0x1F1FF

/** How many regional indicators run back from [at] to [start]: an odd count means [at] ends a flag's pair. */
private fun regionalIndicatorsBefore(
    text: String,
    start: Int,
    at: Int,
): Int {
    var count = 0
    var i = at
    while (i > start && isRegionalIndicator(text.codePointBefore(i))) {
        count++
        i -= Character.charCount(text.codePointBefore(i))
    }
    return count
}

private const val ZERO_WIDTH_JOINER = 0x200D

/**
 * For each of [chunks] (from [chunkPlain]), the direction its `Text` must take, or null to take its own: true for
 * right-to-left, false for left-to-right (#1344, #2250). A piece of a paragraph [chunkPlain] cut takes that whole
 * paragraph's direction, from the paragraph's first strong character (UAX #9 P2), so the second half of a
 * right-to-left paragraph doesn't flip to left-to-right at a Latin word or number. A paragraph with no strong
 * character leaves its pieces null, so all of them fall back alike. Linear in the text.
 */
internal fun continuedDirections(chunks: List<String>): List<Boolean?> {
    val directions = arrayOfNulls<Boolean>(chunks.size)
    var i = 0
    while (i < chunks.size) {
        // A run of pieces of one paragraph: each but the last ends without its newline.
        var last = i
        while (last < chunks.lastIndex && !chunks[last].endsWith('\n')) last++
        if (last > i) {
            val rtl = firstStrongIsRtl(chunks, i, last)
            for (k in i..last) directions[k] = rtl
        }
        i = last + 1
    }
    return directions.toList()
}

/** Whether the first strong character of [chunks] from [first] to [last] is right-to-left; null with none. */
private fun firstStrongIsRtl(
    chunks: List<String>,
    first: Int,
    last: Int,
): Boolean? {
    // A surrogate pair is never split across pieces, so each piece can be read by code point on its own.
    val scan = FirstStrong()
    for (k in first..last) {
        val piece = chunks[k]
        scan.read(piece, 0, piece.length)?.let { return it }
    }
    return null
}

/** Whether the first strong character of [text] from [start] to [end] is right-to-left; null with none (#1867). */
internal fun firstStrongIsRtl(
    text: CharSequence,
    start: Int,
    end: Int,
): Boolean? = FirstStrong().read(text, start, end)

/** A first strong character scan (UAX #9 P2) that can go on across pieces of one paragraph. */
private class FirstStrong {
    private var isolates = 0

    /** The direction of the first strong character from [start] to [end], true for right to left; null with none. */
    fun read(
        text: CharSequence,
        start: Int,
        end: Int,
    ): Boolean? {
        var at = start
        while (at < end) {
            val codePoint = Character.codePointAt(text, at)
            when (Character.getDirectionality(codePoint)) {
                // Text inside an isolate doesn't count (UAX #9 P2); an embedding or override does, as in the
                // platform's first-strong heuristic.
                Character.DIRECTIONALITY_LEFT_TO_RIGHT_ISOLATE,
                Character.DIRECTIONALITY_RIGHT_TO_LEFT_ISOLATE,
                Character.DIRECTIONALITY_FIRST_STRONG_ISOLATE,
                -> isolates++
                Character.DIRECTIONALITY_POP_DIRECTIONAL_ISOLATE -> if (isolates > 0) isolates--
                Character.DIRECTIONALITY_LEFT_TO_RIGHT,
                Character.DIRECTIONALITY_LEFT_TO_RIGHT_EMBEDDING,
                Character.DIRECTIONALITY_LEFT_TO_RIGHT_OVERRIDE,
                -> if (isolates == 0) return false
                Character.DIRECTIONALITY_RIGHT_TO_LEFT,
                Character.DIRECTIONALITY_RIGHT_TO_LEFT_ARABIC,
                Character.DIRECTIONALITY_RIGHT_TO_LEFT_EMBEDDING,
                Character.DIRECTIONALITY_RIGHT_TO_LEFT_OVERRIDE,
                -> if (isolates == 0) return true
            }
            at += Character.charCount(codePoint)
        }
        return null
    }
}

/**
 * How many of [chunks], from the first, fit in [shownChars] characters: at least one, so a body always shows
 * something (#2250).
 */
internal fun shownChunkCount(
    chunks: List<String>,
    shownChars: Int,
): Int {
    var total = 0L
    var count = 0
    for (chunk in chunks) {
        total += chunk.length
        if (count > 0 && total > shownChars) break
        count++
    }
    return count
}

/** Where each of [chunks] starts in the text they were cut from. */
internal fun chunkStarts(chunks: List<String>): IntArray {
    val starts = IntArray(chunks.size)
    var at = 0
    for ((i, chunk) in chunks.withIndex()) {
        starts[i] = at
        at += chunk.length
    }
    return starts
}
