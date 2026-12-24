package app.mailcrane.ui.conversation

/**
 * Keeps the list where it was across a held card (#2870, finding 1 of #2850 round 3). A held expanded card has no height
 * (`heldAway`), so when it is the first visible item LazyColumn may move its scroll anchor to the next row, and the card
 * comes back above the screen after a refusal, a No to "Delete for good?" or an Undo.
 *
 * Fed the first visible item on every layout ([seen]). While nothing is held it only remembers that item. When a hold
 * starts, the item remembered is kept if it is a held one. When the holds end ([restoreOnRelease]), the position is
 * given back, unless the user scrolled meanwhile, the card left the list, or the list is already there. Main thread only.
 */
internal class HeldAnchor {
    private var free: Pair<Any, Int>? = null
    private var kept: Pair<Any, Int>? = null
    private var scrolled = false

    /** The first visible item and its scroll offset, after a layout; [heldKeys] are the cards held away now. */
    fun seen(
        key: Any,
        offset: Int,
        heldKeys: Set<Any>,
        scrolling: Boolean = false,
    ) {
        if (heldKeys.isEmpty()) {
            // [kept] stays until [restoreOnRelease] has used it: this layout may come before it.
            free = key to offset
        } else if (kept == null && !scrolled) {
            // The first layout under a hold: [free] is still the one from before it.
            kept = free?.takeIf { it.first in heldKeys }
            // A fling already running as the hold starts is the user's: the list is theirs.
            if (scrolling) scrolled = true
        }
    }

    /** The user scrolled while a card was held: its place is theirs now. */
    fun userScrolled(heldKeys: Set<Any>) {
        if (heldKeys.isNotEmpty()) {
            scrolled = true
            free = null
        }
    }

    /**
     * Where to put the list once nothing is held: the index and offset of the card it was anchored on, or null to leave
     * it ([rows] are the list's keys now, [first] its first visible item and offset, which the next hold starts from).
     */
    fun restoreOnRelease(
        rows: List<Any>,
        first: Pair<Any, Int>?,
    ): Pair<Int, Int>? {
        val firstKey = first?.first
        val anchor = kept
        kept = null
        // The next hold starts from what the list shows now, not from where it was before this one. No layout may
        // come in between to say it again, so it is taken here (review of #2909).
        free = first
        val wasScrolled = scrolled
        scrolled = false
        if (anchor == null || wasScrolled || firstKey == anchor.first) return null
        val index = rows.indexOf(anchor.first)
        return if (index < 0) null else index to anchor.second
    }
}
