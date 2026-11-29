package app.mailcrane.core

/**
 * The last value read successfully (#792): a failed read gives it back instead of an empty result that would
 * look like nothing is there. [onFailure] hears about each failure (for a log line: kinds only, never content).
 */
class LastGood<T>(
    initial: T,
    private val onFailure: (SyncFailure) -> Unit = {},
) {
    @Volatile
    private var last: T = initial

    /** Runs [read]; on success keeps and returns its value, on a [SyncFailure] returns the last one. */
    fun read(read: () -> T): T =
        try {
            read().also { last = it }
        } catch (e: SyncFailure) {
            onFailure(e)
            last
        }
}
