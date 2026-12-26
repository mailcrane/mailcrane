package app.mailcrane.ui.message

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The screen-lock prompt closed with no answer reaching the screen (#2777 QA: Back on the system PIN screen showed no
 * "Unlock your phone" notice): the screen's window got its focus back and kept it, so the screen counts it a cancel.
 * It reads only the window's focus, never the library's fragment, which may stay after the prompt (#2777 review).
 */
@OptIn(ExperimentalCoroutinesApi::class)
class PromptClosedTest {
    private val settle = PROMPT_CLOSED_AFTER_MS
    private val shows = PROMPT_SHOWS_WITHIN_MS

    private fun TestScope.watch(focused: MutableStateFlow<Boolean>) =
        launch { awaitPromptClosed(focused, settleMs = settle, showsWithinMs = shows) }.also { runCurrent() }

    @Test
    fun `the prompt taking the focus and giving it back for good counts as closed`() =
        runTest {
            val focused = MutableStateFlow(true)
            val closed = watch(focused)
            focused.value = false
            runCurrent()
            focused.value = true
            advanceTimeBy(settle - 1)
            assertFalse(closed.isCompleted)
            advanceTimeBy(2)
            assertTrue(closed.isCompleted)
        }

    @Test
    fun `a prompt that never takes the focus counts as closed once it had time to show`() =
        runTest {
            // #2777 review: the library showed nothing and sent no answer, or an overlay took no focus.
            val focused = MutableStateFlow(true)
            val closed = watch(focused)
            advanceTimeBy(shows - 1)
            assertFalse(closed.isCompleted)
            advanceTimeBy(2)
            assertTrue(closed.isCompleted)
        }

    @Test
    fun `a prompt that takes the focus in time isn't closed while it's up`() =
        runTest {
            val focused = MutableStateFlow(true)
            val closed = watch(focused)
            advanceTimeBy(shows - 1)
            focused.value = false
            advanceTimeBy(shows * 4)
            assertFalse(closed.isCompleted)
            focused.value = true
            advanceTimeBy(settle + 1)
            assertTrue(closed.isCompleted)
        }

    @Test
    fun `a window without focus when the prompt was asked for waits for it to come back`() =
        runTest {
            val focused = MutableStateFlow(false)
            val closed = watch(focused)
            advanceTimeBy(shows * 4)
            assertFalse(closed.isCompleted)
            focused.value = true
            advanceTimeBy(settle + 1)
            assertTrue(closed.isCompleted)
        }

    @Test
    fun `a focus back only for a moment, as the fingerprint dialog hands over to the PIN, doesn't count`() =
        runTest {
            val focused = MutableStateFlow(true)
            val closed = watch(focused)
            focused.value = false
            runCurrent()
            focused.value = true
            advanceTimeBy(settle / 3)
            focused.value = false
            advanceTimeBy(settle * 4)
            assertFalse(closed.isCompleted)
            // Back on the PIN screen: closed for good this time.
            focused.value = true
            advanceTimeBy(settle + 1)
            assertTrue(closed.isCompleted)
        }
}
