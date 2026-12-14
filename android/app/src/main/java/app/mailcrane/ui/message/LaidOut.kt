package app.mailcrane.ui.message

/**
 * How far a message's body has its own height (#2225 QA, #2272), for a conversation's card: until it has, the cards
 * below it may only seem on screen, and it may only seem shown enough at its header's height.
 */
enum class LaidOut {
    /**
     * Its page isn't drawn yet, or its body is still downloading: it isn't seen, and the cards below it wait, for at
     * most [MessageWebView.DRAW_MAX_MS].
     */
    PENDING,

    /**
     * Not drawn within [MessageWebView.DRAW_MAX_MS], and with no height of its own (#2272): the cards below it no
     * longer wait, but it isn't seen itself, nor its remote images loaded, until it has one. A sender controls whether
     * its page ever draws.
     */
    TIMED_OUT,

    /** It has its own height. */
    DONE,
    ;

    companion object {
        /** A card's, from its page's and its open quote's: pending if either is, else timed out if either is. */
        fun of(
            first: LaidOut,
            second: LaidOut,
        ): LaidOut =
            when {
                first == PENDING || second == PENDING -> PENDING
                first == TIMED_OUT || second == TIMED_OUT -> TIMED_OUT
                else -> DONE
            }
    }
}
