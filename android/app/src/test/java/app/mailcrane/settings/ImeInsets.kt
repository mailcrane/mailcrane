package app.mailcrane.settings

import android.view.View
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.requestFocus
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import org.junit.Assert.assertTrue

/** The keyboard's share of the window height in the keyboard tests (#2357). */
internal const val KEYBOARD_SHARE = 0.4f

/**
 * Sends [view] (the composition's `LocalView`) an IME inset [KEYBOARD_SHARE] of the window tall, as the system does
 * when the keyboard opens, and returns where the keyboard's top is.
 */
internal fun ComposeContentTestRule.showKeyboard(view: View): Dp {
    val window = onRoot().getBoundsInRoot().bottom
    val height = window * KEYBOARD_SHARE
    runOnUiThread {
        val px = (height.value * view.resources.displayMetrics.density).toInt()
        val insets =
            WindowInsetsCompat
                .Builder()
                .setInsets(WindowInsetsCompat.Type.ime(), Insets.of(0, 0, 0, px))
                .setVisible(WindowInsetsCompat.Type.ime(), true)
                .build()
        ViewCompat.dispatchApplyWindowInsets(view, insets)
    }
    waitForIdle()
    return window - height
}

/**
 * Focuses [field] and checks it ends above [keyboardTop] (plus [slack], for a case that overlaps on purpose; say why at
 * the call). The bound comes from the inset sent, not the code, and the field's end is its unclipped one: inside a
 * scroll, `getBoundsInRoot` stops at the scroll's edge, which is the keyboard's top, so a field running under the
 * keyboard would always pass (#2395).
 */
internal fun ComposeContentTestRule.assertAboveKeyboard(
    name: String,
    field: SemanticsNodeInteraction,
    keyboardTop: Dp,
    slack: Dp = 0.dp,
) {
    field.requestFocus()
    waitForIdle()
    val bottom = field.getUnclippedBoundsInRoot().bottom
    assertTrue("$name ends at $bottom, under the keyboard at $keyboardTop", bottom <= keyboardTop + slack)
}

/**
 * Opens the keyboard's connection to the focused text field in [view], as the system keyboard does (#2400). Without
 * one, Compose asks the window to show the cursor on every change, which a device with its keyboard up doesn't do.
 */
internal fun ComposeContentTestRule.keyboardConnection(view: View): InputConnection {
    var connection: InputConnection? = null
    runOnUiThread { connection = view.onCreateInputConnection(EditorInfo()) }
    waitForIdle()
    return checkNotNull(connection) { "the focused field has no keyboard connection" }
}
