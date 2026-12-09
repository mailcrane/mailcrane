package app.mailcrane.ui.components

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.InputModeManager

/**
 * Touch mode as after a tap on a device, which a Robolectric compose view never enters: buttons and chips can't
 * take focus until something asks for keyboard mode (#1381). Provide it as `LocalInputModeManager`.
 */
internal class AfterATap : InputModeManager {
    override var inputMode by mutableStateOf(InputMode.Touch)

    override fun requestInputMode(inputMode: InputMode): Boolean {
        this.inputMode = inputMode
        return true
    }
}
