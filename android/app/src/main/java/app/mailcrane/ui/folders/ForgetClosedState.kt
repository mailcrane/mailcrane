package app.mailcrane.ui.folders

import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.SaveableStateHolder

/**
 * Drops the saved state (scroll position) of a screen once it closes (#1312).
 *
 * A conversation or the search results sit in a `SaveableStateProvider` so their list keeps its place while a
 * message is open over them. When the screen itself closes, as opposed to being covered, [holder] must not keep
 * its state: opening it again starts at the top, and the holder doesn't collect a state per thread ever opened.
 * Pass the key of the screen that is open now, or null when none is; a key that was passed before and isn't now
 * is removed. Call it where it is composed in every state of the host, before any early return.
 */
@Composable
internal fun ForgetClosedState(
    holder: SaveableStateHolder,
    openKey: String?,
) {
    val previous = remember { arrayOfNulls<String>(1) }
    // After the composition is applied, so a provider that just left has already saved its state to remove.
    SideEffect {
        val before = previous[0]
        if (before != null && before != openKey) holder.removeState(before)
        previous[0] = openKey
    }
}
