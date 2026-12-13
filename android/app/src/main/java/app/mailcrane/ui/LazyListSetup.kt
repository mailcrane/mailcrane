package app.mailcrane.ui

import androidx.compose.foundation.ComposeFoundationFlags
import androidx.compose.foundation.ExperimentalFoundationApi

/**
 * How the app's lazy lists prefetch, set once before any screen shows (#2171).
 *
 * Compose foundation 1.13 made a "cache window" the lists' default prefetch. Inside a shared-element or
 * lookahead scope, as the mailbox's list is, the window's start can stay behind after long flings; one later
 * measure then composes every row from that start to the first one shown, in a single frame. QA's recipe froze
 * for 11 s, composing about 1,800 rows (`CacheWindowLogic.keepAroundItems`). This turns the lists back to the
 * prefetch of 1.12, which composes only the next row in the scroll's direction.
 *
 * Check again when foundation is upgraded: b/536884365 tracks the flag, and its removal will make this fail to
 * compile.
 */
@OptIn(ExperimentalFoundationApi::class)
object LazyListSetup {
    fun init() {
        ComposeFoundationFlags.isPreferDefaultCacheWindowOverPrefetchStrategyLazyList = false
    }
}
