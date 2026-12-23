package app.mailcrane.notify

import android.content.Context
import android.os.SystemClock

/**
 * The ids of the notifications posted with a sender or Subject and not taken away since, kept across a
 * restart (#2635). The system doesn't list one the user snoozed in the shade, and the ids a process
 * remembers die with it, so after a restart only this list lets hiding cancel it before its snooze ends
 * and it comes back. One list per [Kind]. An entry older than [MAX_AGE_MS] is dropped (a snooze in the
 * shade lasts hours), and the newest [MAX_IDS] are kept. Times are since boot, as no notification outlives a
 * reboot: a wall-clock jump never ages an entry early, and one timed after now is from before a reboot and
 * dropped (#2635 review). Each add is committed before it returns, so a process killed after a post still
 * has it. A removal for a post made hidden is committed too, or a restart could cancel that hidden post; the
 * others (withdrawn, swept) are written in the background, as one lost only costs a cancel that does nothing
 * (withdraw runs on the main thread, #2635 review). Never throws: an unreadable list is an empty one.
 */
internal object ContentPosts {
    /** Whose notifications a list holds: they share no id space. */
    enum class Kind(
        val key: String,
    ) {
        MAIL("mail"),
        SNOOZE("snooze"),
    }

    private const val PREFS = "notify_content_posts"

    /** How long an entry is kept: far longer than a snooze in the shade lasts. */
    internal const val MAX_AGE_MS = 7L * 24 * 60 * 60 * 1000

    /** How far after now an entry's time may be before it counts as written before a reboot. */
    private const val REBOOT_LEEWAY_MS = 60_000L

    /** How many entries are kept at most, the newest. */
    internal const val MAX_IDS = 500

    /** Guards each read and write, so two posts never drop each other's entry. */
    private val lock = Any()

    /**
     * Adds [ids], about to be posted with content at [now] (since boot): written before the post, so a process
     * killed right after it still has the entry (#2635 review). A post refused leaves its entry: harmless.
     */
    fun add(
        context: Context,
        kind: Kind,
        ids: Collection<Int>,
        now: Long = SystemClock.elapsedRealtime(),
    ) {
        if (ids.isEmpty()) return
        update(context, kind, durable = true) { entries ->
            // Never the time an entry already has, so a sweep that read it before tells the post apart.
            // Always later than the entry's time, even for adds within one millisecond (#2635 review).
            ids.forEach { id -> entries[id] = maxOf(now, (entries[id] ?: (now - 1)) + 1) }
            // A minute's leeway for those moved past now just above.
            entries.entries.removeAll { now - it.value >= MAX_AGE_MS || it.value > now + REBOOT_LEEWAY_MS }
            if (entries.size > MAX_IDS) {
                val keep =
                    entries.entries
                        .sortedByDescending { it.value }
                        .take(MAX_IDS)
                        .map { it.key }
                        .toSet()
                entries.keys.retainAll(keep)
            }
        }
    }

    /** Forgets [ids]: taken away, or posted again without content ([durable], committed before it returns). */
    fun remove(
        context: Context,
        kind: Kind,
        ids: Collection<Int>,
        durable: Boolean = false,
    ) {
        if (ids.isEmpty()) return
        update(context, kind, durable) { it.keys.removeAll(ids.toSet()) }
    }

    /** The ids in [kind]'s list. */
    fun ids(
        context: Context,
        kind: Kind,
    ): Set<Int> = entries(context, kind).keys

    /** [kind]'s list: each id with when it was posted. */
    fun entries(
        context: Context,
        kind: Kind,
    ): Map<Int, Long> = synchronized(lock) { read(context, kind).toMap() }

    /**
     * Forgets each of [read] (from [entries]) still there as it was read: one posted again since, its time
     * changed, stays (#2635 review), so a sweep never drops a post that came during it.
     */
    fun removeIfUnchanged(
        context: Context,
        kind: Kind,
        read: Map<Int, Long>,
    ) {
        if (read.isEmpty()) return
        update(context, kind, durable = false) { entries -> read.forEach { (id, at) -> entries.remove(id, at) } }
    }

    private fun update(
        context: Context,
        kind: Kind,
        durable: Boolean,
        change: (MutableMap<Int, Long>) -> Unit,
    ) {
        synchronized(lock) {
            try {
                val entries = read(context, kind)
                change(entries)
                val encoded = entries.map { (id, at) -> "$id:$at" }.toSet()
                val edit = prefs(context).edit().putStringSet(kind.key, encoded)
                if (durable) edit.commit() else edit.apply()
            } catch (_: RuntimeException) {
                // The list can't be written: this process's own memory still covers what it posted.
            }
        }
    }

    private fun read(
        context: Context,
        kind: Kind,
    ): MutableMap<Int, Long> {
        val stored =
            try {
                prefs(context).getStringSet(kind.key, null).orEmpty()
            } catch (_: RuntimeException) {
                emptySet()
            }
        val entries = HashMap<Int, Long>()
        for (entry in stored) {
            val id = entry.substringBefore(':').toIntOrNull() ?: continue
            val at = entry.substringAfter(':', "").toLongOrNull() ?: continue
            entries[id] = at
        }
        return entries
    }

    private fun prefs(context: Context) = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
}
