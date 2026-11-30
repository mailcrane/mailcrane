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
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.max

/** Space above and below the title's line in a top bar that grew with the text (#1084). */
private val TITLE_PADDING = 12.dp

/** The same for a title with a second line under it: Material's 64 dp fits both at normal size. */
private val TWO_LINE_PADDING = 8.dp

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
    /** The style of a second line under the title (an account's address), when there is one (#1106 self-review). */
    subtitleStyle: TextStyle? = null,
) {
    TopAppBar(
        title = title,
        modifier = modifier,
        navigationIcon = navigationIcon,
        actions = actions,
        expandedHeight = topBarHeight(subtitleStyle),
        windowInsets = windowInsets,
        colors = colors,
        scrollBehavior = scrollBehavior,
    )
}

/**
 * Material's 64 dp, or the title's line (and [subtitle]'s, when there is one) at the current font size plus
 * padding each side.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun topBarHeight(subtitle: TextStyle? = null): Dp {
    val density = LocalDensity.current
    val titleLine = MaterialTheme.typography.titleLarge.lineHeight
    val title = with(density) { titleLine.toDp() }
    val content =
        if (subtitle == null) {
            title + TITLE_PADDING * 2
        } else {
            title + with(density) { subtitle.lineHeight.toDp() } + TWO_LINE_PADDING * 2
        }
    return max(TopAppBarDefaults.TopAppBarExpandedHeight, content)
}
