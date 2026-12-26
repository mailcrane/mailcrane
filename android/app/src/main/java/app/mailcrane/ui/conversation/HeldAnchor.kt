package app.mailcrane.ui.conversation

import androidx.compose.runtime.saveable.Saver

/**
 * Keeps the list where it was across a held card (#2870, finding 1 of #2850 round 3). A held expanded card has no height
 * (`heldAway`), so when it is the first visible item LazyColumn may move its scroll anchor to the next row, and the card
 * comes back above the screen after a refusal, a No to "Delete for good?" or an Undo.
 *
 * Fed the first visible item on every layout ([seen]). When a card's hold starts and the layout before it had that card
 * first, its place is kept. Each hold is given back on its own as it ends ([release], #2914), so a second hold still
 * running doesn't delay the first one's; it is left alone if the user scrolled meanwhile, the card left the list, or the
 * list is already there. A place taken while another kept card was away is stale once that card is back, so it is
 * dropped then. The state survives a rotation through [saver]. Main thread only.
 */
internal class HeldAnchor {
    /** Where a held card was, and the cards that were held away when that was measured. */
    private class Kept(
        val offset: Int,
        val under: Set<Any>,
    )

    /** The first visible item and its offset at the last layout, and the cards held away then. */
    private var free: Pair<Any, Int>? = null
    private var freeHeld: Set<Any> = emptySet()

    /** Every hold a layout has seen, so each is looked at once; a key with no entry in [kept] has no place. */
    private val known = LinkedHashSet<Any>()

    /** The places kept, by held card, in the order the holds started. */
    private val kept = LinkedHashMap<Any, Kept>()

    /** The first visible item and its scroll offset, after a layout; [heldKeys] are the cards held away now. */
    fun seen(
        key: Any,
        offset: Int,
        heldKeys: Set<Any>,
        scrolling: Boolean = false,
    ) {
        val before = free
        for (held in heldKeys) {
            if (!known.add(held)) continue
            // The first layout under this hold: [free] is still the one from before it. A fling already running as
            // the hold starts is the user's: the list is theirs.
            if (!scrolling && before != null && before.first == held) {
                kept[held] = Kept(before.second, freeHeld)
            }
        }
        free = key to offset
        freeHeld = heldKeys.toSet()
    }

    /** The user scrolled while cards were held: their places are theirs now. Holds that start later keep theirs. */
    fun userScrolled(heldKeys: Set<Any>) {
        if (heldKeys.isEmpty()) return
        for (held in heldKeys) {
            // Seen by a layout or not yet, the hold is the user's: a later layout mustn't take a place for it.
            known.add(held)
            kept.remove(held)
        }
        free = null
    }

    /**
     * Where to put the list as the holds of [left] end while [heldKeys] stay held: the index and offset of the card it
     * was anchored on, or null to leave it ([rows] are the list's keys now, [first] its first visible item and offset,
     * which a next hold starts from).
     */
    fun release(
        left: Set<Any>,
        heldKeys: Set<Any>,
        rows: List<Any>,
        first: Pair<Any, Int>?,
    ): Pair<Int, Int>? {
        val firstKey = first?.first
        // A next hold starts from what the list shows now, not from where it was before this one. No layout may come
        // in between to say it again, so it is taken here (review of #2909).
        free = first
        freeHeld = heldKeys.toSet()
        var target: Pair<Int, Int>? = null
        // In the order the holds started: an earlier card's place was measured with fewer cards away.
        for (key in kept.keys.filter { it in left }) {
            val place = kept.remove(key) ?: continue
            val index = rows.indexOf(key)
            // A card that left the list gets no height back, so nothing else moves.
            if (index < 0) continue
            // This card has its height again: a place measured while it was away is stale now.
            kept.values.removeAll { key in it.under }
            if (target == null && firstKey != key) target = index to place.offset
        }
        known.removeAll(left)
        withoutUnder(left)
        return target
    }

    /**
     * The holds this anchor saw that are not in [heldKeys]: the ones to [release]. From its own record, not from the
     * screen's last look at the held set, so a hold that started and ended while the screen waited still ends (review
     * of #2926).
     */
    fun ended(heldKeys: Set<Any>): Set<Any> = known.filterTo(LinkedHashSet()) { it !in heldKeys }

    /**
     * Forgets the holds that ended while no screen watched them (during a rotation, or before a process death that
     * emptied the held set), moving nothing: a stale place must not be given back when the same card is held again
     * (self-review of #2914). A place a still-held card took while one of them was away stays: no restore moved the
     * list for them, so it is still where that card was (review of #2926).
     */
    fun forgetAllBut(heldKeys: Set<Any>) {
        val ended = ended(heldKeys)
        if (ended.isEmpty()) return
        for (key in ended) kept.remove(key)
        known.removeAll(ended)
        withoutUnder(ended)
        freeHeld = freeHeld.filterTo(LinkedHashSet()) { it in heldKeys }
    }

    /** Takes [ended] out of what the kept places were measured under: those cards are no longer held away. */
    private fun withoutUnder(ended: Set<Any>) {
        for (entry in kept.entries) {
            val place = entry.value
            if (place.under.any { it in ended }) entry.setValue(Kept(place.offset, place.under - ended))
        }
    }

    /** [release] of every hold: nothing is held any more. */
    fun restoreOnRelease(
        rows: List<Any>,
        first: Pair<Any, Int>?,
    ): Pair<Int, Int>? = release(known.toSet(), emptySet(), rows, first)

    companion object {
        /** Only keys a Bundle holds as they are (message ids, fold keys); with any other, nothing is saved. */
        private fun savable(key: Any?): Boolean = key is Long || key is String

        /**
         * Across a rotation (#2914): the held set outlives the screen in the view model, so the places taken before
         * it must too. Flat lists of keys and offsets; a saved state that doesn't read back is dropped, never thrown.
         */
        val saver: Saver<HeldAnchor, Any> =
            Saver(
                save = { anchor ->
                    val keys =
                        anchor.known + anchor.freeHeld + anchor.kept.values.flatMap { it.under } +
                            listOfNotNull(anchor.free?.first)
                    if (keys.all(::savable)) {
                        arrayListOf<Any?>(
                            anchor.free?.first,
                            anchor.free?.second,
                            ArrayList<Any>(anchor.freeHeld),
                            ArrayList<Any>(anchor.known),
                            ArrayList<Any?>(
                                anchor.kept.flatMap { (key, place) ->
                                    listOf(key, place.offset, ArrayList<Any>(place.under))
                                },
                            ),
                        )
                    } else {
                        null
                    }
                },
                restore = { saved -> restoreFrom(saved) ?: HeldAnchor() },
            )

        private fun restoreFrom(saved: Any): HeldAnchor? {
            val fields = saved as? List<*> ?: return null
            val freeKey = fields.getOrNull(0)
            val freeOffset = fields.getOrNull(1) as? Int
            val freeHeld = keys(fields.getOrNull(2)) ?: return null
            val known = keys(fields.getOrNull(3)) ?: return null
            val kept = fields.getOrNull(4) as? List<*> ?: return null
            if (kept.size % 3 != 0) return null
            val anchor = HeldAnchor()
            if (freeKey != null) {
                if (!savable(freeKey) || freeOffset == null) return null
                anchor.free = freeKey to freeOffset
            }
            anchor.freeHeld = freeHeld
            anchor.known.addAll(known)
            for (entry in kept.chunked(3)) {
                val key = entry[0]
                val offset = entry[1] as? Int
                val under = keys(entry[2])
                if (key == null || !savable(key) || offset == null || under == null) return null
                anchor.kept[key] = Kept(offset, under)
            }
            return anchor
        }

        private fun keys(saved: Any?): Set<Any>? {
            val list = saved as? List<*> ?: return null
            val keys = LinkedHashSet<Any>()
            for (key in list) {
                if (key == null || !savable(key)) return null
                keys.add(key)
            }
            return keys
        }
    }
}
