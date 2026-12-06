package app.mailcrane.ui.components

import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusEventModifierNode
import androidx.compose.ui.focus.FocusState
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEvent
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.KeyInputModifierNode
import androidx.compose.ui.input.key.SoftKeyboardInterceptionModifierNode
import androidx.compose.ui.input.key.isAltPressed
import androidx.compose.ui.input.key.isCtrlPressed
import androidx.compose.ui.input.key.isMetaPressed
import androidx.compose.ui.input.key.isShiftPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.type
import androidx.compose.ui.node.CompositionLocalConsumerModifierNode
import androidx.compose.ui.node.ModifierNodeElement
import androidx.compose.ui.node.currentValueOf
import androidx.compose.ui.platform.InspectorInfo
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalInputModeManager

/**
 * Tab moves focus to the next stop and Shift+Tab to the previous one, instead of typing a tab (#1381).
 *
 * For multi-line text fields: Compose lets only single-line fields leave on Tab, so a keyboard-only user was
 * stuck in the compose body and the signature field. Reaching every control by keyboard comes first, in plain
 * text mode too (where a tab would survive); with formatting on, the HTML part turned a typed tab into one space
 * anyway. Only the key press changes: text that arrives in one piece (an input method's commit, a paste) is not
 * touched.
 *
 * Tab with Ctrl, Alt or Meta held is not touched here (the spec of #1381 leaves those to the system and the
 * field), and every other key passes through. A plain Tab is always used up, even when no stop is left to move
 * to: falling through would type the tab this is here to stop. The release of a Tab whose press was used up here
 * is used up too while focus is still here; any other release passes through.
 *
 * The key is caught before the soft keyboard too: an input method that handles hardware keys (Gboard with a
 * physical keyboard, some CJK layouts) sees a key before the app's own handlers and could type the tab itself.
 *
 * The press leaves touch mode first, as the platform does for a Tab it gets to handle: used up this early, it
 * never got there, and in touch mode buttons and chips can't take focus, so after a tap on the screen Shift+Tab
 * from the compose body found no stop above it.
 */
fun Modifier.tabMovesFocus(): Modifier = this then TabMovesFocusElement

private object TabMovesFocusElement : ModifierNodeElement<TabMovesFocusNode>() {
    override fun create() = TabMovesFocusNode()

    override fun update(node: TabMovesFocusNode) = Unit

    override fun InspectorInfo.inspectableProperties() {
        name = "tabMovesFocus"
    }

    override fun hashCode() = 0

    override fun equals(other: Any?) = other === this
}

private class TabMovesFocusNode :
    Modifier.Node(),
    KeyInputModifierNode,
    SoftKeyboardInterceptionModifierNode,
    FocusEventModifierNode,
    CompositionLocalConsumerModifierNode {
    /** A Tab press was used up here and its release hasn't come yet. */
    private var pressed = false

    // Before the input method, which could type the tab itself.
    override fun onPreInterceptKeyBeforeSoftKeyboard(event: KeyEvent) = handle(event)

    override fun onInterceptKeyBeforeSoftKeyboard(event: KeyEvent) = false

    // Before the text field's own handler, which would type the tab.
    override fun onPreKeyEvent(event: KeyEvent) = handle(event)

    override fun onKeyEvent(event: KeyEvent) = false

    // Focus gone: the release goes to wherever it went.
    override fun onFocusEvent(focusState: FocusState) {
        if (!focusState.hasFocus) pressed = false
    }

    private fun handle(event: KeyEvent): Boolean {
        if (event.key != Key.Tab) return false
        when (event.type) {
            KeyEventType.KeyUp -> {
                val mine = pressed
                pressed = false
                return mine
            }
            KeyEventType.KeyDown -> {
                if (event.isCtrlPressed || event.isAltPressed || event.isMetaPressed) return false
                pressed = true
                val direction = if (event.isShiftPressed) FocusDirection.Previous else FocusDirection.Next
                currentValueOf(LocalInputModeManager).requestInputMode(InputMode.Keyboard)
                currentValueOf(LocalFocusManager).moveFocus(direction)
                return true
            }
            else -> return false
        }
    }
}
