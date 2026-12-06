package app.mailcrane.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.text.TextAutoSize
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ProvideTextStyle
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarColors
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.TopAppBarScrollBehavior
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.isTraversalGroup
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.traversalIndex
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.LineBreak
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.max
import androidx.compose.ui.unit.sp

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

/** The smallest a fixed title shrinks to beside the bar's buttons: still larger than the normal-size title at 2.0. */
private val TITLE_MIN_SIZE = 16.sp

/** Where a title that doesn't fit beside the buttons goes: under them, lined up with the bar's own title. */
private val TITLE_ROW_PADDING = 16.dp

/**
 * A top bar with a fixed title, a screen's name from the strings ("New rule", "Settings"). Unlike a subject or a
 * folder name, such a title is never cut short (#1379): beside the buttons it is one line, shrunk from `titleLarge`
 * down to 16 sp when it needs to; when even that doesn't fit, it shows whole on a row of its own under the buttons,
 * as Material's medium top bar does. The buttons' row is then Material's 64 dp rather than a title's height, which
 * holds a text button such as Save up to the 2.0 the system font size goes to. The title goes back beside the
 * buttons when it fits again (rotation, a smaller font), since the line beside them is still laid out, unseen, to tell.
 *
 * [subtitle], a second line such as an account's address, goes with the title, and the two are the screen's heading
 * for TalkBack, read before the buttons wherever they show. No screen with such a title scrolls its bar away, so the
 * row under the buttons doesn't take a scroll behaviour.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun MailcraneTopBar(
    title: String,
    modifier: Modifier = Modifier,
    navigationIcon: @Composable () -> Unit = {},
    actions: @Composable RowScope.() -> Unit = {},
    windowInsets: WindowInsets = TopAppBarDefaults.windowInsets,
    colors: TopAppBarColors = TopAppBarDefaults.topAppBarColors(),
    subtitle: (@Composable () -> Unit)? = null,
    /** The style of [subtitle], for the bar's height; without one, `bodyMedium`'s height is allowed for. */
    subtitleStyle: TextStyle? = null,
) {
    // Whether the title, at its smallest, still doesn't fit beside the buttons.
    var below by remember { mutableStateOf(false) }
    // The value the composition was built with: while it says under, that row is still there, so the line beside the
    // buttons stays hidden even once the layout finds it fits again, or the title shows twice for a frame.
    val composedBelow = below
    // One heading for the title and its subtitle, so TalkBack names the account with the screen (#396).
    val shown = Modifier.semantics(mergeDescendants = true) { heading() }
    // Read before the buttons, beside them or under them alike (#1758 review).
    val first = shown.semantics { traversalIndex = -1f }
    Column(modifier.semantics { isTraversalGroup = true }) {
        TopAppBar(
            title = {
                // Always laid out, so a change of size or width is seen; only shown while it fits. Hidden in the
                // draw phase, which comes after the layout that measured it, so a title that doesn't fit is never
                // drawn cut short, even for the frame before it moves (#1758 review).
                Column(
                    Modifier
                        .graphicsLayer { alpha = if (below || composedBelow) 0f else 1f }
                        .then(if (below) Modifier.clearAndSetSemantics {} else first),
                ) {
                    TopBarTitle(
                        text = title,
                        modifier = if (below) Modifier else Modifier.testTag(TOP_BAR_TITLE_TAG),
                        onTextLayout = { below = titleDoesNotFit(it) },
                    )
                    // Only where it shows: the row under the buttons has it then (#1758 review).
                    if (!below) subtitle?.invoke()
                }
            },
            navigationIcon = navigationIcon,
            actions = actions,
            expandedHeight =
                if (below) {
                    TopAppBarDefaults.TopAppBarExpandedHeight
                } else {
                    topBarHeight(subtitleStyle ?: subtitle?.let { MaterialTheme.typography.bodyMedium })
                },
            windowInsets = windowInsets,
            colors = colors,
        )
        if (below) {
            Column(
                first
                    .fillMaxWidth()
                    .background(colors.containerColor)
                    .windowInsetsPadding(windowInsets.only(WindowInsetsSides.Horizontal))
                    .padding(start = TITLE_ROW_PADDING, end = TITLE_ROW_PADDING, bottom = TITLE_PADDING),
            ) {
                // The colour and text style the bar gives its title slot, so a subtitle looks the same here.
                CompositionLocalProvider(LocalContentColor provides colors.titleContentColor) {
                    ProvideTextStyle(MaterialTheme.typography.titleLarge) {
                        Text(
                            text = title,
                            // Balanced lines when it needs more than one, broken between words.
                            style = LocalTextStyle.current.copy(lineBreak = LineBreak.Heading),
                            modifier = Modifier.testTag(TOP_BAR_TITLE_TAG),
                        )
                        subtitle?.invoke()
                    }
                }
            }
        }
    }
}

/** The test tag of a fixed title where it shows, beside the buttons or under them. */
internal const val TOP_BAR_TITLE_TAG = "top-bar-title"

/** A one-line title cut with an ellipsis, which shrinking to [TITLE_MIN_SIZE] didn't avoid. */
internal fun titleDoesNotFit(layout: TextLayoutResult): Boolean = layout.lineCount > 0 && layout.isLineEllipsized(0)

/**
 * A fixed title beside the bar's buttons (#1379): one line, shrunk from `titleLarge` down to 16 sp when it needs to,
 * then cut with an ellipsis, which [MailcraneTopBar] reads to move it under the buttons.
 */
@Composable
internal fun TopBarTitle(
    text: String,
    modifier: Modifier = Modifier,
    onTextLayout: (TextLayoutResult) -> Unit = {},
) {
    Text(
        text = text,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        autoSize =
            TextAutoSize.StepBased(
                minFontSize = TITLE_MIN_SIZE,
                maxFontSize = MaterialTheme.typography.titleLarge.fontSize,
            ),
        onTextLayout = onTextLayout,
        modifier = modifier,
    )
}
