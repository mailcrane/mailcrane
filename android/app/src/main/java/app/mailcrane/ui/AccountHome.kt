package app.mailcrane.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.saveable.SaveableStateHolder
import androidx.compose.runtime.saveable.rememberSaveableStateHolder

/**
 * Holds the shown account's home screens (Settings and its pages, an open message) while a screen that
 * replaces the home, Add account, is in front, so Back from there lands where the user was (#1878). Only the
 * account shown in [accountId] keeps its state: once another account (or none) is shown, the previous one's
 * is dropped, so a switch still starts that account's screens fresh.
 */
@Composable
fun rememberAccountHomeStates(accountId: Long?): SaveableStateHolder {
    val states = rememberSaveableStateHolder()
    // Dropped as soon as another account is shown, in the same frame, so a quick switch back finds nothing.
    DisposableEffect(accountId) { onDispose { accountId?.let(states::removeState) } }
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
