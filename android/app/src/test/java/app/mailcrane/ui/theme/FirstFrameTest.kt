package app.mailcrane.ui.theme

import android.app.Application
import android.os.Looper
import android.view.View
import androidx.activity.ComponentActivity
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import java.time.Duration

/** The launch window waits for the stored appearance, but never for more than a second (#1142). */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class FirstFrameTest {
    @Test
    fun holdsUntilReadyOrTheTimeout() {
        assertTrue("not read yet", shouldHoldFirstFrame(ready = false, elapsedMs = 200))
        // A second without them: draw with defaults.
        assertFalse(shouldHoldFirstFrame(ready = false, elapsedMs = 1_000))
        assertFalse(shouldHoldFirstFrame(ready = true, elapsedMs = 0))
        assertFalse(shouldHoldFirstFrame(ready = true, elapsedMs = 5_000))
    }

    private fun content(): View =
        Robolectric
            .buildActivity(ComponentActivity::class.java)
            .setup()
            .get()
            .findViewById(android.R.id.content)

    /** True when the window's next draw is cancelled. */
    private fun View.drawCancelled(): Boolean = viewTreeObserver.dispatchOnPreDraw()

    @Test
    fun aDrawWaitsUntilTheValuesAreRead() {
        val content = content()
        var ready = false
        var timedOut = 0
        content.holdFirstFrameUntil(ready = { ready }, onTimeout = { timedOut++ })
        assertTrue(content.drawCancelled())
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(300))
        assertTrue(content.drawCancelled())
        ready = true
        assertFalse(content.drawCancelled())
        assertEquals("read in time", 0, timedOut)
    }

    @Test
    fun valuesNeverReadDrawWithinASecond() {
        // A DataStore that never answers: the app still draws, with today's defaults, and says why once.
        val content = content()
        var timedOut = 0
        content.holdFirstFrameUntil(ready = { false }, onTimeout = { timedOut++ })
        assertTrue(content.drawCancelled())
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(FIRST_FRAME_TIMEOUT_MS))
        assertFalse(content.drawCancelled())
        assertEquals(1, timedOut)
        // The listener is gone: later frames draw, and the timeout isn't reported again.
        assertFalse(content.drawCancelled())
        assertEquals(1, timedOut)
    }
}
