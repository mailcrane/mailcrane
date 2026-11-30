package app.mailcrane.ui.theme

import android.os.SystemClock
import android.view.View
import android.view.ViewTreeObserver

/**
 * How long the launch window waits for the stored appearance before the app draws with defaults (#1142): a
 * DataStore failure or a slow disk must never leave the app blank.
 */
const val FIRST_FRAME_TIMEOUT_MS = 1_000L

/**
 * How much longer the draw waits after [FIRST_FRAME_TIMEOUT_MS] for the defaults to compose, so the timeout never
 * releases a blank frame (#1142 review). Composing takes a frame or two; this only bounds a composition that hangs.
 */
const val FIRST_FRAME_GRACE_MS = 500L

/**
 * Whether the first frame still waits: until the app has composed ([ready]), for at most [FIRST_FRAME_TIMEOUT_MS]
 * plus [FIRST_FRAME_GRACE_MS].
 */
fun shouldHoldFirstFrame(
    ready: Boolean,
    elapsedMs: Long,
): Boolean = !ready && elapsedMs < FIRST_FRAME_TIMEOUT_MS + FIRST_FRAME_GRACE_MS

/**
 * Keeps this view's window from drawing until [ready] is true (#1142), so the launch window (and the system splash on
 * Android 12+) stays up instead of a frame in the wrong theme. A cancelled draw makes the window try again on the
 * next frame, so [ready] is checked once a frame. After [FIRST_FRAME_TIMEOUT_MS], [onTimeout] runs once (the app then
 * composes its defaults, which makes [ready] true), and the draw keeps waiting for that, at most
 * [FIRST_FRAME_GRACE_MS] more.
 */
fun View.holdFirstFrameUntil(
    ready: () -> Boolean,
    onTimeout: () -> Unit = {},
    now: () -> Long = SystemClock::uptimeMillis,
) {
    val start = now()
    var timedOut = false
    viewTreeObserver.addOnPreDrawListener(
        object : ViewTreeObserver.OnPreDrawListener {
            override fun onPreDraw(): Boolean {
                val elapsed = now() - start
                val isReady = ready()
                if (!isReady && !timedOut && elapsed >= FIRST_FRAME_TIMEOUT_MS) {
                    timedOut = true
                    onTimeout()
                }
                if (shouldHoldFirstFrame(isReady, elapsed)) return false
                viewTreeObserver.removeOnPreDrawListener(this)
                return true
            }
        },
    )
}
