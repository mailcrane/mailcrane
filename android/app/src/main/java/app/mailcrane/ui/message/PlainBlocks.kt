package app.mailcrane.ui.message

import androidx.compose.runtime.Immutable

/**
 * A block of lines of a plain body, from [start] to [end] in the text (#1867): its lines with the line break between
 * them, without the last line's break. [rtl] is the direction of the block's first strong character (UAX #9 P2), true
 * for right to left, or null when it has none.
 */
@Immutable
internal data class PlainBlock(
    val start: Int,
    val end: Int,
    val rtl: Boolean?,
    /**
     * Whether a line of the block would take another direction on its own: one that starts with a Latin word in a
     * right-to-left block, or holds no strong character at all. Only such a block needs its direction set.
     */
    val needsDirection: Boolean,
)

/**
 * The blocks of lines of [text] (#1867). A body laid out with `TextDirection.Content` starts a new bidi paragraph at
 * every line break, so a hard-wrapped right-to-left paragraph whose next line starts with a Latin word or a number is
 * drawn half right to left, half left to right. Read as a block instead, each of its lines takes the block's direction
 * ([plainPieces]).
 *
 * A line joins the block of the line before it only when that line looks hard-wrapped: at most [PLAIN_WRAP_MAX]
 * code units (RFC 5322 §2.1.1 and RFC 3676 §4.2 ask for at most 78 characters), and either at least [PLAIN_WRAP_MIN]
 * or ending with a space, format=flowed's soft line break. A short line, such as a sentence of a
 * notice in two languages, or a long one that was never wrapped, ends its block, so the next line keeps its own
 * direction as before (#1344). A line longer than [PLAIN_WRAP_MAX] never joins the block above it either, and a line
 * mostly in the other script than the block's starts a block of its own ([otherScript]): a notice whose sentences are
 * long enough to look wrapped keeps its per-line directions too.
 *
 * A block also ends at a blank line (only white space, a CR of a CRLF too, or only quote markers: a quote's paragraph
 * break), and a new one starts where the quote depth changes (the count of leading `>`, spaces between them allowed)
 * and at a signature delimiter, `-- ` (RFC 3676 §4.3), so an attribution line doesn't decide the direction of the
 * quote below it, nor a message of its signature. A quoted line is decided by its text after the markers: `>` and
 * spaces are neutral, so the first strong scan passes them.
 *
 * Inside isolates nothing counts, as in [continuedDirections]. A line break ends a bidi paragraph, and with it any
 * isolate, so each line is read on its own. Linear in the text.
 */
internal fun plainBlocks(text: String): List<PlainBlock> {
    val blocks = ArrayList<PlainBlock>()
    var blockStart = -1
    var blockEnd = 0
    var depth = 0
    var rtl: Boolean? = null
    var mixed = false
    // Lines without a strong character before the block's first strong one: they take its direction later.
    var neutralLead = false
    // Whether the block's last line looks hard-wrapped, so the next line continues its paragraph.
    var wrapped = false

    fun close() {
        if (blockStart >= 0) blocks += PlainBlock(blockStart, blockEnd, rtl, rtl != null && (mixed || neutralLead))
        blockStart = -1
        rtl = null
        mixed = false
        neutralLead = false
    }

    var pos = 0
    while (pos < text.length) {
        val newline = text.indexOf('\n', pos)
        val lineEnd = if (newline < 0) text.length else newline
        val next = if (newline < 0) text.length else newline + 1
        val lineDepth = quoteDepth(text, pos, lineEnd)
        if (isBlank(text, quoteEnd(text, pos, lineEnd), lineEnd)) {
            close()
        } else {
            if (blockStart >= 0 &&
                (
                    !wrapped ||
                        tooLong(text, pos, lineEnd) ||
                        lineDepth != depth ||
                        isSignatureDelimiter(text, pos, lineEnd) ||
                        otherScript(text, quoteEnd(text, pos, lineEnd), lineEnd, rtl)
                )
            ) {
                close()
            }
            if (blockStart < 0) {
                blockStart = pos
                depth = lineDepth
            }
            blockEnd = lineEnd
            wrapped = looksWrapped(text, pos, lineEnd)
            val own = firstStrongIsRtl(text, pos, lineEnd)
            when {
                rtl == null && own == null -> neutralLead = true
                rtl == null -> rtl = own
                own != rtl -> mixed = true
            }
        }
        pos = next
    }
    close()
    return blocks
}

/**
 * The most pieces [plainPieces] adds to [chunkPlain]'s to give blocks their direction (#1867). Each piece is a `Text`,
 * and a hostile body of thousands of short blocks of alternating directions would compose one per block; past this,
 * the body is shown as before, each line in its own direction.
 */
internal const val PLAIN_DIRECTED_PIECES = 200

/** The shortest line, in UTF-16 code units without the CR, that [plainBlocks] reads as wrapped (#1867). */
internal const val PLAIN_WRAP_MIN = 30

/** The longest line [plainBlocks] reads as wrapped: longer, the line was never hard-wrapped (#1867). */
internal const val PLAIN_WRAP_MAX = 100

/**
 * A plain body cut for display (#1867): [pieces] joined are the text, one `Text` each, and [directions] holds the
 * direction of each, true for right to left, false for left to right, or null to let each of its lines take its own.
 */
@Immutable
internal class PlainPieces(
    val pieces: List<String>,
    val directions: List<Boolean?>,
)

/**
 * [chunks] (from [chunkPlain] over [text]) cut again where a block of [blocks] needs its direction set, and each
 * piece's direction (#1867). A paragraph style would keep one `Text`, but its edge is a line break of its own, so
 * each would draw an empty line more; pieces laid out one under the other don't, as the pieces of a long body show (#2250).
 *
 * A piece is cut only where two lines can't share a direction, so an ordinary body is [chunks] as they are, with
 * [continuedDirections]: a line of a block that [PlainBlock.needsDirection] must take the block's; a line of another
 * block with a strong character may take its own (null) or that same one, which it resolves to anyway; a line with
 * no strong character only its own; a blank line any. Past [PLAIN_DIRECTED_PIECES] more pieces, [chunks] as they are.
 */
internal fun plainPieces(
    text: String,
    chunks: List<String> = chunkPlain(text),
    blocks: List<PlainBlock> = plainBlocks(text),
): PlainPieces {
    val continued = continuedDirections(chunks)
    if (blocks.none { it.needsDirection }) return PlainPieces(chunks, continued)
    val pieces = ArrayList<String>(chunks.size + 4)
    val directions = ArrayList<Boolean?>(chunks.size + 4)
    var block = 0
    var chunkStart = 0
    for ((i, chunk) in chunks.withIndex()) {
        val chunkEnd = chunkStart + chunk.length
        var pieceStart = chunkStart
        var allowed = ANY
        var at = chunkStart
        while (at < chunkEnd) {
            // Bounded by the chunk: a long paragraph cut in many chunks is still scanned once.
            var lineEnd = at
            while (lineEnd < chunkEnd && text[lineEnd] != '\n') lineEnd++
            if (lineEnd < chunkEnd) lineEnd++
            while (block < blocks.size && blocks[block].end < at) block++
            val owner = blocks.getOrNull(block)?.takeIf { it.start <= at }
            val line =
                when {
                    owner == null -> ANY
                    owner.needsDirection -> only(owner.rtl)
                    continued[i] != null -> only(continued[i])
                    owner.rtl == null -> CONTENT
                    else -> CONTENT or only(owner.rtl)
                }
            if ((allowed and line) == 0) {
                pieces += text.substring(pieceStart, at)
                directions += chosen(allowed)
                if (pieces.size > chunks.size + PLAIN_DIRECTED_PIECES) return PlainPieces(chunks, continued)
                pieceStart = at
                allowed = line
            } else {
                allowed = allowed and line
            }
            at = lineEnd
        }
        pieces += text.substring(pieceStart, chunkEnd)
        directions += chosen(allowed)
        chunkStart = chunkEnd
    }
    if (pieces.size > chunks.size + PLAIN_DIRECTED_PIECES) return PlainPieces(chunks, continued)
    return PlainPieces(pieces, directions)
}

// The directions a piece may take, as bits: its lines' own (Content), right to left, left to right.
private const val CONTENT = 1
private const val RTL = 2
private const val LTR = 4
private const val ANY = CONTENT or RTL or LTR

private fun only(rtl: Boolean?): Int =
    when (rtl) {
        true -> RTL
        false -> LTR
        null -> CONTENT
    }

/** The direction a piece takes of those it may: its lines' own where it can, so an ordinary piece is as before. */
private fun chosen(allowed: Int): Boolean? =
    when {
        (allowed and CONTENT) != 0 -> null
        (allowed and RTL) != 0 -> true
        else -> false
    }

private fun isBlank(
    text: String,
    start: Int,
    end: Int,
): Boolean {
    for (i in start until end) if (!text[i].isWhitespace()) return false
    return true
}

/** Where the line's leading quote markers end, the spaces between and after them too. */
private fun quoteEnd(
    text: String,
    start: Int,
    end: Int,
): Int {
    var i = start
    while (i < end && (text[i] == '>' || text[i] == ' ')) i++
    return i
}

/** Whether the line looks hard-wrapped: as long as a wrapped line, or shorter with a soft line break (RFC 3676 §4.2). */
private fun looksWrapped(
    text: String,
    start: Int,
    end: Int,
): Boolean {
    val stop = if (end > start && text[end - 1] == '\r') end - 1 else end
    return !tooLong(text, start, end) && (stop - start >= PLAIN_WRAP_MIN || (stop > start && text[stop - 1] == ' '))
}

/** Whether the line is longer than [PLAIN_WRAP_MAX] without its CR: never hard-wrapped, so a paragraph of its own. */
private fun tooLong(
    text: String,
    start: Int,
    end: Int,
): Boolean {
    val stop = if (end > start && text[end - 1] == '\r') end - 1 else end
    return stop - start > PLAIN_WRAP_MAX
}

/** How many `>` start the line, spaces between them allowed. */
private fun quoteDepth(
    text: String,
    start: Int,
    end: Int,
): Int {
    var depth = 0
    var i = start
    while (i < end && (text[i] == '>' || text[i] == ' ')) {
        if (text[i] == '>') depth++
        i++
    }
    return depth
}

/**
 * Whether the line from [start] to [end] is in the other script of a block whose direction is [rtl] (#1867): more of
 * its words are of the other direction than of [rtl]'s, a word's direction being that of its first strong character
 * outside isolates. Such a line, a sentence of a notice in two languages say, even one that names a brand, starts a
 * block of its own and keeps its direction (#1344). A line with one word of the other direction, a link, a name or
 * `iPhone 15`, still joins, and so does a line that only starts with such a word: a wrapped line can be either. A
 * continuation line of two or more words all in the other script keeps its own direction, as before #1867.
 */
private fun otherScript(
    text: String,
    start: Int,
    end: Int,
    rtl: Boolean?,
): Boolean {
    if (rtl == null) return false
    var isolates = 0
    var inWord = false
    var word: Boolean? = null
    var own = 0
    var other = 0

    fun endWord() {
        when (word) {
            null -> {}
            rtl -> own++
            else -> other++
        }
        inWord = false
        word = null
    }

    var at = start
    while (at < end) {
        val codePoint = Character.codePointAt(text, at)
        if (Character.isWhitespace(codePoint)) {
            endWord()
        } else {
            inWord = true
        }
        val strong =
            when (Character.getDirectionality(codePoint)) {
                Character.DIRECTIONALITY_LEFT_TO_RIGHT_ISOLATE,
                Character.DIRECTIONALITY_RIGHT_TO_LEFT_ISOLATE,
                Character.DIRECTIONALITY_FIRST_STRONG_ISOLATE,
                -> {
                    isolates++
                    null
                }
                Character.DIRECTIONALITY_POP_DIRECTIONAL_ISOLATE -> {
                    if (isolates > 0) isolates--
                    null
                }
                Character.DIRECTIONALITY_LEFT_TO_RIGHT,
                Character.DIRECTIONALITY_LEFT_TO_RIGHT_EMBEDDING,
                Character.DIRECTIONALITY_LEFT_TO_RIGHT_OVERRIDE,
                -> false
                Character.DIRECTIONALITY_RIGHT_TO_LEFT,
                Character.DIRECTIONALITY_RIGHT_TO_LEFT_ARABIC,
                Character.DIRECTIONALITY_RIGHT_TO_LEFT_EMBEDDING,
                Character.DIRECTIONALITY_RIGHT_TO_LEFT_OVERRIDE,
                -> true
                else -> null
            }
        if (inWord && word == null && isolates == 0) word = strong
        at += Character.charCount(codePoint)
    }
    endWord()
    return other > 1 && other > own
}

/** Whether the line is `-- ` (RFC 3676 §4.3), with the CR of a CRLF. */
private fun isSignatureDelimiter(
    text: String,
    start: Int,
    end: Int,
): Boolean {
    val stop = if (end > start && text[end - 1] == '\r') end - 1 else end
    return stop - start == 3 && text.startsWith("-- ", start)
}
