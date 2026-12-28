package app.mailcrane.ui.message

/**
 * A web link longer than this is never handed to another app or the clipboard (#3127). A sender can put a link of any
 * length in a message; one over the binder's 1 MB limit crashed the app on a tap. 8,192 is well above any real link
 * (browsers and servers commonly stop at 2,048 to 8,192) and far below that limit: even with every character three
 * UTF-8 bytes, a link this long stays under 32 KB. Mail links keep their own cap, `MAX_MAILTO_CHARS`.
 */
internal const val MAX_WEB_LINK_CHARS = 8_192

/** The link preview shows at most this many of a link's characters, then "…" (#3127). */
internal const val LINK_PREVIEW_SHOWN_CHARS = 2_000

/** Whether [url] is over [MAX_WEB_LINK_CHARS]: it is shown, but never opened or copied (#3127). */
internal fun tooLongToOpen(url: String): Boolean = url.length > MAX_WEB_LINK_CHARS

/**
 * [url] as the preview shows it: its first [LINK_PREVIEW_SHOWN_CHARS] characters and "…" when it is longer, so a very
 * long link is never laid out whole (one long line froze the reader, see `PlainChunks.kt`). A surrogate pair is never
 * split.
 */
internal fun shownLink(url: String): String {
    if (url.length <= LINK_PREVIEW_SHOWN_CHARS) return url
    val splitsPair = Character.isHighSurrogate(url[LINK_PREVIEW_SHOWN_CHARS - 1])
    val end = if (splitsPair) LINK_PREVIEW_SHOWN_CHARS - 1 else LINK_PREVIEW_SHOWN_CHARS
    return url.substring(0, end) + "…"
}
