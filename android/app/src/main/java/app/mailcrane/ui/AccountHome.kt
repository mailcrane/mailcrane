package app.mailcrane.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.SaveableStateHolder
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue

/**
 * Holds the shown account's home screens (Settings and its pages, an open message) while a screen that
 * replaces the home, Add account, is in front, so Back from there lands where the user was (#1878). Only the
 * account shown in [accountId] keeps its state: once another account (or none) is shown, the previous one's
 * is dropped, so a switch still starts that account's screens fresh. An account added from Settings drops
 * the shown one's state itself ([SaveableStateHolder.removeState]) before Add account closes, as the new
 * account is shown only once it has been read.
 */
@Composable
fun rememberAccountHomeStates(accountId: Long?): SaveableStateHolder {
    val states = rememberSaveableStateHolder()
    // The account whose state is kept, saved with it: after the app is recreated on another account, the
    // restored one is dropped too. In the frame the switch is drawn, so a quick switch back finds nothing.
    var kept by rememberSaveable { mutableStateOf(accountId) }
    SideEffect {
        val previous = kept
        if (previous != accountId) {
            previous?.let(states::removeState)
            kept = accountId
        }
    }
    return states
}

/**
 * The home of account [accountId]: a new key per account, so its screens start fresh, with its saved state
 * kept in [states] while the home leaves the screen (Add account, #1878) and given back when it returns.
 */
@Composable
fun AccountHome(
    states: SaveableStateHolder,
    accountId: Long,
    content: @Composable () -> Unit,
) {
    key(accountId) { states.SaveableStateProvider(accountId, content) }
}
