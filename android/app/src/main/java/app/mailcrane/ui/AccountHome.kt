package app.mailcrane.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.saveable.SaveableStateHolder
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder

/** No account shown: account ids are SQLite row ids, never negative. */
private const val NO_ACCOUNT = Long.MIN_VALUE

/**
 * Holds the shown account's home screens (Settings and its pages, an open message) while a screen that
 * replaces the home, Add account, is in front, so Back from there lands where the user was (#1878). Only the
 * account shown in [accountId] keeps its state: once another account (or none) is shown, with the accounts
 * read ([known]), the previous one's is dropped, so a switch still starts that account's screens fresh. An
 * account added from Settings drops the shown one's state itself ([SaveableStateHolder.removeState]) before
 * Add account closes, as the new account is shown only once it has been read.
 */
@Composable
fun rememberAccountHomeStates(
    accountId: Long?,
    known: Boolean,
): SaveableStateHolder {
    val states = rememberSaveableStateHolder()
    // The account whose state is kept, saved with it: after the app is recreated on another account, the
    // restored one is dropped too. Read only here, so a plain saved holder, not observed state (#1892 review).
    // A LongArray, which a Bundle holds as it is; NO_ACCOUNT for none.
    val kept = rememberSaveable { longArrayOf(accountId ?: NO_ACCOUNT) }
    // In the frame the switch is drawn, so a quick switch back finds nothing. Not before the accounts are read:
    // a recreated app has no account for a moment, and the restored home must survive it (#1892 review).
    SideEffect {
        val shown = accountId ?: NO_ACCOUNT
        val previous = kept[0]
        if (known && previous != shown) {
            if (previous != NO_ACCOUNT) states.removeState(previous)
            kept[0] = shown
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
