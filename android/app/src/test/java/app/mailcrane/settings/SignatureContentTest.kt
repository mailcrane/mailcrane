package app.mailcrane.settings

import android.app.Application
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsNotFocused
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.test.requestFocus
import androidx.compose.ui.test.withKeyDown
import androidx.compose.ui.unit.dp
import app.mailcrane.core.AccountSignature
import app.mailcrane.ui.components.AfterATap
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

    /** After a tap the screen is in touch mode, where Save can't take focus until Tab leaves it (#1381). */
    @OptIn(ExperimentalTestApi::class)
    @Test
    fun afterATapTabStillReachesSave() {
        var state by mutableStateOf(SignatureState(loaded = true))
        val modes = AfterATap()
        compose.setContent {
            MailcraneTheme {
                CompositionLocalProvider(LocalInputModeManager provides modes) {
                    SignatureContent(
                        state = state,
                        onTextChange = { state = state.copy(text = it) },
                        onEnabledChange = {},
                        onSave = {},
                    )
                }
            }
        }
        val field = compose.onNode(hasSetTextAction())
        field.performTextInput("Hello")
        field.requestFocus()
        field.performKeyInput { pressKey(Key.Tab) }
        compose.waitForIdle()
        assertEquals("Hello", state.text)
        assertEquals(InputMode.Keyboard, modes.inputMode)
        compose.onNodeWithText("Save signature").assertIsFocused()
    }

    @OptIn(ExperimentalTestApi::class)
    @Test
    fun tabLeavesAnUnchangedSignatureWithoutTypingATab() {
        // #1755 review: with nothing changed, Save is disabled. Where focus lands next (the disabled Save
        // or the box after it) differed between CI runs under Robolectric, so only the parts that held
        // in every run are checked here: no tab typed, and focus left the field. QA row 7b checks the rest.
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
        compose.onNodeWithText("Save signature").assertIsNotEnabled()
    }
}
