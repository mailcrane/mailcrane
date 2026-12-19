package app.mailcrane.core

/**
 * Text from another app is checked here before it goes to the core (#2559). Java strings are UTF-16 and may hold a
 * lone surrogate; UniFFI encodes every string to UTF-8 with an encoder that reports malformed input, so one lone
 * surrogate throws `CharacterCodingException`, which no caller expects, and the app dies.
 *
 * This says whether [text] encodes to UTF-8 as it is: every surrogate in it is half of a pair.
 */
fun isWellFormedUtf16(text: String): Boolean = firstLoneSurrogate(text) < 0

/** [text] with each lone surrogate replaced by U+FFFD, as a UTF-8 decoder shows a bad byte; pairs are kept. */
fun wellFormedUtf16(text: String): String {
    var i = firstLoneSurrogate(text)
    if (i < 0) return text
    val out = StringBuilder(text.length).append(text, 0, i)
    while (i < text.length) {
        val c = text[i]
        if (c.isHighSurrogate() && i + 1 < text.length && text[i + 1].isLowSurrogate()) {
            out.append(c).append(text[i + 1])
            i += 2
        } else {
            out.append(if (c.isSurrogate()) '\uFFFD' else c)
            i++
        }
    }
    return out.toString()
}

/** The index of the first surrogate in [text] that isn't half of a pair, or -1. */
private fun firstLoneSurrogate(text: String): Int {
    var i = 0
    while (i < text.length) {
        val c = text[i]
        if (c.isHighSurrogate() && i + 1 < text.length && text[i + 1].isLowSurrogate()) {
            i += 2
        } else if (c.isSurrogate()) {
            return i
        } else {
            i++
        }
    }
    return -1
}
