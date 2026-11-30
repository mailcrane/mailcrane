package app.mailcrane.ui.components

import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarColors
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.TopAppBarScrollBehavior
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.max

/** Space above and below the title's line in a top bar that grew with the text (#1084). */
private val TITLE_PADDING = 12.dp

/**
 * The app's one top bar (#1084): Material's [TopAppBar], at least 64 dp tall, and taller when the title's line is
 * (large font sizes), so the title is never cut off vertically. It stays one row and never shrinks the user's
 * text; a long title shortens sideways with an ellipsis, as #340 decided. Every screen uses this, not
 * [TopAppBar] directly: xtask's lint checks that.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun MailcraneTopBar(
    title: @Composable () -> Unit,
    modifier: Modifier = Modifier,
    navigationIcon: @Composable () -> Unit = {},
    actions: @Composable RowScope.() -> Unit = {},
    windowInsets: WindowInsets = TopAppBarDefaults.windowInsets,
    colors: TopAppBarColors = TopAppBarDefaults.topAppBarColors(),
    scrollBehavior: TopAppBarScrollBehavior? = null,
) {
    TopAppBar(
        title = title,
        modifier = modifier,
        navigationIcon = navigationIcon,
        actions = actions,
        expandedHeight = topBarHeight(),
        windowInsets = windowInsets,
        colors = colors,
        scrollBehavior = scrollBehavior,
    )
}

/** Material's 64 dp, or the title style's line height at the current font size plus [TITLE_PADDING] each side. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun topBarHeight(): Dp {
    val lineHeight = MaterialTheme.typography.titleLarge.lineHeight
    val line = with(LocalDensity.current) { lineHeight.toDp() }
    return max(TopAppBarDefaults.TopAppBarExpandedHeight, line + TITLE_PADDING * 2)
}
