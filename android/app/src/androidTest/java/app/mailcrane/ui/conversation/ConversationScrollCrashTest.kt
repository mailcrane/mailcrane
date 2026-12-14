package app.mailcrane.ui.conversation

import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.Text
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Modifier
import androidx.test.core.app.ActivityScenario
import androidx.test.ext.junit.runners.AndroidJUnit4
import app.mailcrane.ui.message.SafeWebView
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

/**
 * #2253 on a device or emulator: a list of animated rows, each a tall HTML message in [SafeWebView], as the
 * conversation lays out its expanded cards, scrolled down and back up 50 times, slowly and in flings. A RenderThread
 * crash (`GLFunctorDrawable::onDraw`, SIGSEGV) kills the process, which fails this test by name ("Process crashed").
 *
 * The smallest host rather than ConversationScreen, whose view model needs the native core and a store. Animated
 * scrolls (animateScrollBy) rather than touch swipes: androidTest has no Compose test artifact. CI doesn't run
 * connectedDebugAndroidTest; the Maestro flows in android/maestro/pr/2253-*.yaml are CI's oracle.
 */
@RunWith(AndroidJUnit4::class)
class ConversationScrollCrashTest {
    @Test
    fun scrollingTallHtmlRowsDownAndBackUpDoesNotCrash() {
        ActivityScenario.launch(ComponentActivity::class.java).use { scenario ->
            lateinit var state: LazyListState
            lateinit var scope: CoroutineScope
            scenario.onActivity { activity ->
                activity.setContent {
                    state = rememberLazyListState()
                    scope = rememberCoroutineScope()
                    LazyColumn(Modifier.fillMaxSize(), state = state) {
                        items(ROWS, key = { it }) { row ->
                            // As ConversationScreen's rows: animated, so a placement or fade draws through a layer.
                            Column(Modifier.animateItem()) {
                                Text("Message ${row + 1}")
                                SafeWebView(
                                    html = tallHtml(row),
                                    allowRemote = false,
                                    inlinePart = { null },
                                    onOpenLink = {},
                                )
                            }
                        }
                    }
                }
            }
            // The first pages load and draw.
            Thread.sleep(SETTLE_MS)
            repeat(CYCLES) { cycle ->
                // Even cycles slow (many small steps, pages drawn in between), odd ones fling-like (big jumps).
                val step = if (cycle % 2 == 0) SLOW_STEP_PX else FLING_STEP_PX
                scrollTo(scenario, scope, state, step, toEnd = true)
                scrollTo(scenario, scope, state, step, toEnd = false)
            }
            var alive = false
            var first = -1
            scenario.onActivity { activity ->
                alive = !activity.isFinishing && !activity.isDestroyed
                first = state.firstVisibleItemIndex
            }
            assertTrue("the activity went", alive)
            // Back at the top: every scroll ran, none was cut short.
            assertEquals(0, first)
        }
    }

    /** Scrolls by [step] px at a time until the list's end (or start), letting a frame or two pass in between. */
    private fun scrollTo(
        scenario: ActivityScenario<ComponentActivity>,
        scope: CoroutineScope,
        state: LazyListState,
        step: Float,
        toEnd: Boolean,
    ) {
        repeat(MAX_STEPS) {
            var done = false
            var job: Job? = null
            scenario.onActivity {
                done = if (toEnd) !state.canScrollForward else !state.canScrollBackward
                if (!done) job = scope.launch { state.animateScrollBy(if (toEnd) step else -step) }
            }
            if (done) return
            runBlocking { withTimeout(STEP_TIMEOUT_MS) { job?.join() } }
            Thread.sleep(PAUSE_MS)
        }
    }

    private companion object {
        const val ROWS = 6
        const val CYCLES = 50
        const val SLOW_STEP_PX = 600f
        const val FLING_STEP_PX = 4_000f
        const val MAX_STEPS = 200
        const val STEP_TIMEOUT_MS = 10_000L
        const val PAUSE_MS = 16L
        const val SETTLE_MS = 2_000L

        /** About 2,000 px of HTML: 40 paragraphs. */
        fun tallHtml(row: Int): String =
            buildString {
                append("<html><body>")
                repeat(40) { append("<p>Paragraph ${it + 1} of message ${row + 1}, synthetic text.</p>") }
                append("</body></html>")
            }
    }
}
