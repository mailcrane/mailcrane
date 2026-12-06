package app.mailcrane.ui.components

import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEvent
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.KeyInputModifierNode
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

/**
 * Tab moves focus to the next stop and Shift+Tab to the previous one, instead of typing a tab (#1381).
 *
 * For multi-line text fields: Compose lets only single-line fields leave on Tab, so a keyboard-only user was
 * stuck in the compose body and the signature field. Reaching every control by keyboard comes first, in plain
 * text mode too (where a tab would survive); with formatting on, the HTML part turned a typed tab into one space
 * anyway. Only the key press changes; a pasted tab is kept.
 *
 * Tab with Ctrl, Alt or Meta held is not touched here (the spec of #1381 leaves those to the system and the
 * field), and every other key passes through. A plain Tab is always used up, even when no stop is left to move
 * to: falling through would type the tab this is here to stop.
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
    CompositionLocalConsumerModifierNode {
    // Before the text field's own handler, which would type the tab.
    override fun onPreKeyEvent(event: KeyEvent): Boolean {
        if (event.type != KeyEventType.KeyDown || event.key != Key.Tab) return false
        if (event.isCtrlPressed || event.isAltPressed || event.isMetaPressed) return false
        val direction = if (event.isShiftPressed) FocusDirection.Previous else FocusDirection.Next
        currentValueOf(LocalFocusManager).moveFocus(direction)
        return true
    }

    override fun onKeyEvent(event: KeyEvent) = false
}
