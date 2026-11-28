package app.mailcrane

import android.util.Log
import app.mailcrane.core.CoreLog
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Debug builds only: how the start view came about, to find a rare Inbox flash before All inboxes on a cold
 * start (#646). Logs ids and setting names only, never message content (AGENTS.md §4). Filter logcat on
 * "mailcrane" and "start:".
 */
object StartLog {
    private val firstDrawer = AtomicBoolean(true)

    /** Whether the running activity was recreated from saved state, set by [MainActivity]. */
    @Volatile
    var activityRecreated: Boolean = false

    /** The accounts view model picked where to open. */
    fun choice(
        view: String,
        accountId: Long?,
        unified: Boolean,
        folderId: Long?,
    ) = log("choice view=$view account=$accountId unified=$unified folder=$folderId")

    /** A folder drawer view model was created, with [firstSelected] as its first open folder. */
    fun drawerCreated(
        accountId: Long,
        startFolderId: Long?,
        firstSelected: Long?,
    ) {
        // The first drawer of this process: a true cold start, unless the activity was recreated.
        val first = firstDrawer.getAndSet(false)
        log(
            "drawer account=$accountId start=$startFolderId first=$firstSelected " +
                "firstInProcess=$first activityRecreated=$activityRecreated",
        )
    }

    private fun log(line: String) {
        if (!BuildConfig.DEBUG) return
        // Log isn't there in JVM tests.
        runCatching { Log.i(CoreLog.TAG, "start: $line") }
    }
}
