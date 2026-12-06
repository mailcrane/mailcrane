package app.mailcrane.ui.components

import android.app.Application
import android.view.View
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.size
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isAltPressed
import androidx.compose.ui.input.key.isCtrlPressed
import androidx.compose.ui.input.key.isMetaPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.test.requestFocus
import androidx.compose.ui.test.withKeyDown
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import android.view.KeyEvent as AndroidKeyEvent

/** Tab with Ctrl, Alt or Meta is not [tabMovesFocus]'s (#1381): it reaches the parent, for the system. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class TabMovesFocusTest {
    @get:Rule
    val compose = createComposeRule()

    @OptIn(ExperimentalTestApi::class)
    @Test
    fun tabWithCtrlAltOrMetaPassesThrough() {
        val reached = mutableListOf<String>()
        compose.setContent {
            Column(
                Modifier.onKeyEvent { event ->
                    if (event.type == KeyEventType.KeyDown && event.key == Key.Tab) {
                        reached +=
                            when {
                                event.isCtrlPressed -> "ctrl"
                                event.isAltPressed -> "alt"
                                event.isMetaPressed -> "meta"
                                else -> "plain"
                            }
                    }
                    false
                },
            ) {
                Box(Modifier.size(10.dp).testTag("before").focusable())
                Box(
                    Modifier
                        .size(10.dp)
                        .testTag("field")
                        .tabMovesFocus()
                        .focusable(),
                )
                Box(Modifier.size(10.dp).testTag("after").focusable())
            }
        }
        val field = compose.onNodeWithTag("field")
        for (modifier in listOf(Key.CtrlLeft, Key.AltLeft, Key.MetaLeft)) {
            field.requestFocus()
            field.performKeyInput { withKeyDown(modifier) { pressKey(Key.Tab) } }
        }
        assertEquals(listOf("ctrl", "alt", "meta"), reached)
        // A plain Tab is used up: it moves focus to the next stop and the parent never sees it.
        field.requestFocus()
        field.performKeyInput { pressKey(Key.Tab) }
        compose.waitForIdle()
        assertEquals(listOf("ctrl", "alt", "meta"), reached)
        compose.onNodeWithTag("after").assertIsFocused()
        // Shift+Tab goes back.
        field.requestFocus()
        field.performKeyInput { withKeyDown(Key.ShiftLeft) { pressKey(Key.Tab) } }
        compose.waitForIdle()
        compose.onNodeWithTag("before").assertIsFocused()
    }

    @OptIn(ExperimentalTestApi::class)
    @Test
    fun aTabReleaseIsUsedUpOnlyAfterItsPress() {
        // #1755 review: the release of a used-up press is used up too; one whose press passed through passes too.
        val released = mutableListOf<String>()
        compose.setContent {
            Column(
                Modifier.onKeyEvent { event ->
                    if (event.type == KeyEventType.KeyUp && event.key == Key.Tab) {
                        released += if (event.isCtrlPressed) "ctrl" else "plain"
                    }
                    false
                },
            ) {
                Box(
                    Modifier
                        .size(10.dp)
                        .testTag("field")
                        // No stop to move to, so the release comes back here.
                        .focusProperties {
                            next = FocusRequester.Cancel
                            previous = FocusRequester.Cancel
                        }.tabMovesFocus()
                        .focusable(),
                )
            }
        }
        val field = compose.onNodeWithTag("field")
        field.requestFocus()
        field.performKeyInput { pressKey(Key.Tab) }
        compose.waitForIdle()
        field.assertIsFocused()
        assertEquals(emptyList<String>(), released)
        // Ctrl let go before Tab: the press passed through, so its release does too.
        field.performKeyInput {
            keyDown(Key.CtrlLeft)
            keyDown(Key.Tab)
            keyUp(Key.CtrlLeft)
            keyUp(Key.Tab)
        }
        compose.waitForIdle()
        assertEquals(listOf("plain"), released)
    }

    @Test
    fun aTabIsCaughtBeforeTheSoftKeyboard() {
        // #1755 review: an input method that handles hardware keys sees them before onPreKeyEvent.
        lateinit var view: View
        compose.setContent {
            view = LocalView.current
            Column {
                Box(
                    Modifier
                        .size(10.dp)
                        .testTag("field")
                        .tabMovesFocus()
                        .focusable(),
                )
                Box(Modifier.size(10.dp).testTag("after").focusable())
            }
        }
        compose.onNodeWithTag("field").requestFocus()
        compose.waitForIdle()
        var used = false
        compose.runOnUiThread {
            used =
                view.dispatchKeyEventPreIme(AndroidKeyEvent(AndroidKeyEvent.ACTION_DOWN, AndroidKeyEvent.KEYCODE_TAB))
        }
        compose.waitForIdle()
        assertTrue(used)
        compose.onNodeWithTag("after").assertIsFocused()
    }
}
