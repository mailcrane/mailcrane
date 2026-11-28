package app.mailcrane

import android.util.Log
import app.mailcrane.core.CoreLog
import app.mailcrane.core.UNIFIED_FOLDER_ID
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Debug builds only: how the start view came about, to find a rare Inbox flash before All inboxes on a cold
 * start (#646). Logs kinds only (unified, a folder, none), no ids and never message content (AGENTS.md §4.4,
 * #684 review). Filter logcat on "mailcrane" and "start:".
 */
object StartLog {
    private val firstDrawer = AtomicBoolean(true)

    /** Whether the running activity was recreated from saved state, set by [MainActivity]. */
    @Volatile
    var activityRecreated: Boolean = false

    /** The accounts view model picked where to open: [view] is the stored choice's kind (unified, account, last). */
    fun choice(
        view: String,
        hasAccount: Boolean,
        unified: Boolean,
        folderId: Long?,
    ) = log("choice view=$view account=$hasAccount unified=$unified folder=${kind(folderId)}")

    /** A folder drawer view model was created, with [firstSelected] as its first open folder. */
    fun drawerCreated(
        startFolderId: Long?,
        firstSelected: Long?,
    ) {
        // The first drawer of this process: a true cold start, unless the activity was recreated.
        val first = firstDrawer.getAndSet(false)
        log(
            "drawer start=${kind(startFolderId)} first=${kind(firstSelected)} " +
                "firstInProcess=$first activityRecreated=$activityRecreated",
        )
    }

    private fun kind(folderId: Long?): String =
        when (folderId) {
            null -> "none"
            UNIFIED_FOLDER_ID -> "unified"
            else -> "folder"
        }

    private fun log(line: String) {
        if (!BuildConfig.DEBUG) return
        // Log isn't there in JVM tests.
        runCatching { Log.i(CoreLog.TAG, "start: $line") }
    }
}
