package app.mailcrane.settings

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.assertIsNotFocused
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.test.requestFocus
import androidx.compose.ui.test.withKeyDown
import app.mailcrane.ui.theme.MailcraneTheme
import org.junit.Assert.assertEquals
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
}
