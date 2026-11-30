package app.mailcrane.ui.theme

import android.os.SystemClock
import android.view.View
import android.view.ViewTreeObserver

/**
 * How long the launch window waits for the stored appearance before the app draws with defaults (#1142): a
 * DataStore failure or a slow disk must never leave the app blank.
 */
const val FIRST_FRAME_TIMEOUT_MS = 1_000L

/** Whether the first frame still waits: until the stored values are [ready], for at most [FIRST_FRAME_TIMEOUT_MS]. */
fun shouldHoldFirstFrame(
    ready: Boolean,
    elapsedMs: Long,
): Boolean = !ready && elapsedMs < FIRST_FRAME_TIMEOUT_MS

/**
 * Keeps this view's window from drawing until [ready] is true or [FIRST_FRAME_TIMEOUT_MS] has passed (#1142), so
 * the launch window (and the system splash on Android 12+) stays up instead of a frame in the wrong theme. A
 * cancelled draw makes the window try again on the next frame, so [ready] is checked once a frame. [onTimeout] runs
 * once if it gives up waiting.
 */
fun View.holdFirstFrameUntil(
    ready: () -> Boolean,
    onTimeout: () -> Unit = {},
    now: () -> Long = SystemClock::uptimeMillis,
) {
    val start = now()
    viewTreeObserver.addOnPreDrawListener(
        object : ViewTreeObserver.OnPreDrawListener {
            override fun onPreDraw(): Boolean {
                val isReady = ready()
                if (shouldHoldFirstFrame(isReady, now() - start)) return false
                if (!isReady) onTimeout()
                viewTreeObserver.removeOnPreDrawListener(this)
                return true
            }
        },
    )
}
