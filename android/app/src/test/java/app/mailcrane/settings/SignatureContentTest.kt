package app.mailcrane.settings

import android.app.Application
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsNotFocused
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.test.requestFocus
import androidx.compose.ui.test.withKeyDown
import androidx.compose.ui.unit.dp
import app.mailcrane.core.AccountSignature
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The signature field with a keyboard (#1381). */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the real one loads the native core, which these tests don't need.
@Config(sdk = [35], application = Application::class)
class SignatureContentTest {
    @get:Rule
    val compose = createComposeRule()

    @OptIn(ExperimentalTestApi::class)
    @Test
    fun tabLeavesTheSignatureForSaveWithoutTypingATab() {
        var state by mutableStateOf(SignatureState(loaded = true))
        compose.setContent {
            MailcraneTheme {
                SignatureContent(
                    state = state,
                    onTextChange = { state = state.copy(text = it) },
                    onEnabledChange = {},
                    onSave = {},
                )
            }
        }
        val field = compose.onNode(hasSetTextAction())
        field.performTextInput("Hello")
        field.requestFocus()
        field.performKeyInput { pressKey(Key.Tab) }
        compose.waitForIdle()
        assertEquals("Hello", state.text)
        field.assertIsNotFocused()
        compose.onNodeWithText("Save signature").assertIsFocused()
        // And back.
        compose.onNodeWithText("Save signature").performKeyInput { withKeyDown(Key.ShiftLeft) { pressKey(Key.Tab) } }
        compose.waitForIdle()
        field.assertIsFocused()
        assertEquals("Hello", field.fetchSemanticsNode().config[SemanticsProperties.EditableText].text)
    }

    @OptIn(ExperimentalTestApi::class)
    @Test
    fun tabLeavesAnUnchangedSignatureWithoutTypingATab() {
        // #1755 review: with nothing changed, Save is disabled and not a stop, so Tab goes on to the
        // rest of the screen (the box). A disabled button left focusable took focus and then dropped it.
        val saved = AccountSignature("Hello", true)
        var state by mutableStateOf(SignatureState(loaded = true, text = "Hello", saved = saved))
        compose.setContent {
            MailcraneTheme {
                Column {
                    SignatureContent(
                        state = state,
                        onTextChange = { state = state.copy(text = it) },
                        onEnabledChange = {},
                        onSave = {},
                    )
                    Box(Modifier.size(10.dp).testTag("after").focusable())
                }
            }
        }
        val field = compose.onNode(hasSetTextAction())
        field.requestFocus()
        field.performKeyInput { pressKey(Key.Tab) }
        compose.waitForIdle()
        assertEquals("Hello", state.text)
        assertFalse(state.dirty)
        field.assertIsNotFocused()
        compose.onNodeWithText("Save signature").assertIsNotEnabled().assertIsNotFocused()
        compose.onNodeWithTag("after").assertIsFocused()
    }
}
