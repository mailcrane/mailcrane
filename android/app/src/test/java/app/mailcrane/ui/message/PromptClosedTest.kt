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
 */
@OptIn(ExperimentalCoroutinesApi::class)
class PromptClosedTest {
    private val settle = PROMPT_CLOSED_AFTER_MS

    private var showing = false

    private fun TestScope.watch(focused: MutableStateFlow<Boolean>) =
        launch { awaitPromptClosed(focused, gone = { !showing }, settleMs = settle) }.also { runCurrent() }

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
    fun `a prompt not up yet, or still up, isn't closed`() =
        runTest {
            val focused = MutableStateFlow(true)
            val closed = watch(focused)
            // The prompt hasn't taken the focus yet: the screen still has it.
            advanceTimeBy(settle * 4)
            assertFalse(closed.isCompleted)
            focused.value = false
            advanceTimeBy(settle * 4)
            assertFalse(closed.isCompleted)
            closed.cancel()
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

    @Test
    fun `a focus back while the prompt is still up isn't closed until the prompt goes`() =
        runTest {
            val focused = MutableStateFlow(true)
            showing = true
            val closed = watch(focused)
            focused.value = false
            runCurrent()
            // Split screen: the user taps into the app's half while the prompt still shows.
            focused.value = true
            advanceTimeBy(settle * 4)
            assertFalse(closed.isCompleted)
            // The prompt closes with no answer: its fragment goes.
            showing = false
            advanceTimeBy(settle + 1)
            assertTrue(closed.isCompleted)
        }
}
