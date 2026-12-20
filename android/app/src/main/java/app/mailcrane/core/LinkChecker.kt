package app.mailcrane.core

/** Asks the core where a link really goes (M5-07). A fun interface so tests can fake it. */
fun interface LinkChecker {
    /**
     * The destination and warnings for [target] (the link about to open, already cleaned). The core
     * finds the text the reader saw by matching [tapped] (the URL the web view reported) against
     * [links] from the HTML body; empty for plain-text messages.
     */
    fun check(
        tapped: String,
        target: String,
        links: List<LinkText>,
    ): LinkCheck
}

/**
 * [LinkChecker] backed by the core's `check_tapped_link`, which also warns when the text could not be checked
 * (#2270).
 */
object CoreLinkChecker : LinkChecker {
    override fun check(
        tapped: String,
        target: String,
        links: List<LinkText>,
    ): LinkCheck = checkTappedLink(tapped, target, links)
}

/**
 * Where [url] really goes, when no link text was seen (#2582): the core's `check_link` with no text, as the
 * Unsubscribe confirmation names its page. Its `displayHost` is punycode when the Unicode form could pass for
 * another site.
 */
fun checkUrl(url: String): LinkCheck = checkLink(url, null)
