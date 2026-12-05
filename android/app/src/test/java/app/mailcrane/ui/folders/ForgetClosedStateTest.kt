package app.mailcrane.ui.folders

import android.app.Application
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performScrollToIndex
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * A list covered by a message keeps its place on Back, and a closed one starts at the top (#1312). The host is
 * the same shape as MailboxScreen's: a screen in a `SaveableStateProvider` while it is shown or covered,
 * [ForgetClosedState] for when it closes.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class ForgetClosedStateTest {
    @get:Rule
    val compose = createComposeRule()

    private var thread by mutableStateOf<Long?>(null)
    private var messageOpen by mutableStateOf(false)

    private fun host() {
        compose.setContent {
            val saved = rememberSaveableStateHolder()
            ForgetClosedState(saved, thread?.let { "thread-$it" })
            val id = thread
            if (id != null && !messageOpen) {
                saved.SaveableStateProvider("thread-$id") {
                    LazyColumn(Modifier.testTag("conversation")) {
                        items((1..45).toList()) { Text("subject $it") }
                    }
                }
            } else if (messageOpen) {
                Text("message")
            }
        }
    }

    @Test
    fun backFromAMessageKeepsThePosition() {
        thread = 7
        host()
        compose.scrollToEnd()
        compose.onNodeWithText("subject 45").assertIsDisplayed()
        messageOpen = true
        compose.waitForIdle()
        messageOpen = false
        compose.waitForIdle()
        compose.onNodeWithText("subject 45").assertIsDisplayed()
        assertTrue(compose.onAllNodesWithTextCount("subject 1") == 0)
    }

    @Test
    fun aClosedThreadStartsAtTheTopWhenOpenedAgain() {
        thread = 7
        host()
        compose.scrollToEnd()
        messageOpen = true
        compose.waitForIdle()
        messageOpen = false
        thread = null
        compose.waitForIdle()
        thread = 7
        compose.waitForIdle()
        compose.onNodeWithText("subject 1").assertIsDisplayed()
    }

    @Test
    fun anotherThreadDoesNotInheritThePosition() {
        thread = 7
        host()
        compose.scrollToEnd()
        thread = 8
        compose.waitForIdle()
        compose.onNodeWithText("subject 1").assertIsDisplayed()
        // Back to thread 7: thread 8 replaced it, so its state was forgotten and it starts at the top.
        thread = 7
        compose.waitForIdle()
        compose.onNodeWithText("subject 1").assertIsDisplayed()
    }

    private fun androidx.compose.ui.test.junit4.ComposeContentTestRule.scrollToEnd() {
        onNodeWithTag("conversation").performScrollToIndex(44)
        waitForIdle()
    }

    private fun androidx.compose.ui.test.junit4.ComposeContentTestRule.onAllNodesWithTextCount(text: String) =
        onAllNodesWithText(text).fetchSemanticsNodes().size
}
