package app.mailcrane.ui.folders

import androidx.compose.runtime.Composable
import androidx.compose.runtime.movableContentOf
import androidx.compose.runtime.remember

/**
 * A place for a screen that each mail layout puts somewhere else (#3234): what the screen saves is found again
 * after a rotation from one pane to two, and back.
 *
 * `rememberSaveable`, and the view-model store of `rememberViewModelStoreOwner`, are found again by their position
 * in the composition. A screen called from the one-pane branch and from the list pane has two positions, so its
 * scroll and the rest started anew in the other layout. Positions inside movable content count from the movable
 * content itself, wherever it is called. Pass the same lambda at each call: two that merely look alike are two
 * positions again. Show it at one call at a time.
 */
@Composable
internal fun rememberOnePlace(): @Composable (screen: @Composable () -> Unit) -> Unit =
    remember { movableContentOf<@Composable () -> Unit> { screen -> screen() } }
