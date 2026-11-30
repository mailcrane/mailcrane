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
        // Past the timeout the draw still waits for the defaults to compose (#1142 review), but not forever.
        assertTrue(shouldHoldFirstFrame(ready = false, elapsedMs = FIRST_FRAME_TIMEOUT_MS))
        assertFalse(shouldHoldFirstFrame(ready = false, elapsedMs = FIRST_FRAME_TIMEOUT_MS + FIRST_FRAME_GRACE_MS))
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
    fun valuesNeverReadDrawWithTheDefaultsOnceComposed() {
        // A DataStore that never answers: after a second the app composes its defaults, and the draw waits for that
        // composition rather than releasing a blank frame (#1142 review). It says why once.
        val content = content()
        var composedDefaults = false
        var timedOut = 0
        content.holdFirstFrameUntil(ready = { composedDefaults }, onTimeout = { timedOut++ })
        assertTrue(content.drawCancelled())
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(FIRST_FRAME_TIMEOUT_MS))
        assertTrue("still held until the defaults compose", content.drawCancelled())
        assertEquals(1, timedOut)
        composedDefaults = true
        assertFalse(content.drawCancelled())
        // The listener is gone: later frames draw, and the timeout isn't reported again.
        assertFalse(content.drawCancelled())
        assertEquals(1, timedOut)
    }

    /** A composition that never finishes still draws, half a second after the timeout. */
    @Test
    fun aCompositionThatNeverFinishesStillDraws() {
        val content = content()
        var timedOut = 0
        content.holdFirstFrameUntil(ready = { false }, onTimeout = { timedOut++ })
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(FIRST_FRAME_TIMEOUT_MS))
        assertTrue(content.drawCancelled())
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(FIRST_FRAME_GRACE_MS))
        assertFalse(content.drawCancelled())
        assertEquals(1, timedOut)
    }
}
