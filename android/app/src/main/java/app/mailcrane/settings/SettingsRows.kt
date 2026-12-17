package app.mailcrane.settings

import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.ui.components.tapThroughFling

/**
 * The widest the settings list grows (#1283): on a tablet or a landscape phone it is this wide and centred, as
 * Android's own settings are; narrower screens fill their width.
 */
internal val SETTINGS_MAX_WIDTH = 640.dp

/** The test tag on every chevron, so tests can tell rows that open a screen from the others. */
internal const val CHEVRON_TAG = "settings-chevron"

/**
 * A settings screen's scrolling list (#1283): full width for its scroll and fling, its rows [SETTINGS_MAX_WIDTH] wide at
 * most and centred.
 */
@Composable
internal fun SettingsList(
    padding: PaddingValues,
    scroll: ScrollState,
    modifier: Modifier = Modifier,
    content: @Composable ColumnScope.() -> Unit,
) {
    Column(
        // Shrinks for the keyboard, so a field on a settings page (signature, server, authserv) is scrolled above it
        // (#2357, as the rule editor).
        Modifier
            .fillMaxSize()
            .padding(padding)
            .consumeWindowInsets(padding)
            .imePadding()
            .verticalScroll(scroll, flingBehavior = tapThroughFling()),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Column(modifier.widthIn(max = SETTINGS_MAX_WIDTH).fillMaxWidth(), content = content)
    }
}

/**
 * The mark of a row that opens another screen (#1283): the back arrow turned to point forward, so it points right in
 * a left-to-right language and left in a right-to-left one. The arrow isn't auto-mirrored, so it is turned here once
 * and only in left-to-right. Decorative: the row's text says what it opens (P8).
 */
@Composable
internal fun Chevron() {
    val forward = LocalLayoutDirection.current == LayoutDirection.Ltr
    Icon(
        painter = painterResource(R.drawable.ic_mc_back),
        contentDescription = null,
        tint = MaterialTheme.colorScheme.onSurfaceVariant,
        modifier = Modifier.graphicsLayer(scaleX = if (forward) -1f else 1f).testTag(CHEVRON_TAG),
    )
}

/**
 * A row that opens another screen (#1283): its [title], an optional short [summary], an optional leading [icon] and
 * the chevron. TalkBack reads it as a button.
 */
@Composable
internal fun OpeningRow(
    title: String,
    summary: String?,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    icon: Int? = null,
) {
    ListItem(
        headlineContent = { Text(title) },
        supportingContent =
            summary?.let {
                // Short by design, but wrapped rather than cut at 200 %.
                { Text(it) }
            },
        leadingContent =
            icon?.let {
                {
                    Icon(
                        painterResource(it),
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            },
        trailingContent = { Chevron() },
        modifier = modifier.clickable(role = Role.Button, onClick = onClick),
    )
}

/** A settings section's heading: the one heading style of every settings screen (#1283), and a TalkBack heading. */
@Composable
internal fun SectionHeading(
    text: Int,
    modifier: Modifier = Modifier,
) {
    Text(
        text = stringResource(text),
        style = MaterialTheme.typography.titleSmall,
        color = MaterialTheme.colorScheme.primary,
        modifier =
            modifier
                .padding(start = 16.dp, end = 16.dp, top = 24.dp, bottom = 8.dp)
                .semantics { heading() },
    )
}

/**
 * One switch as a whole row, for touch and TalkBack; the Switch itself stays silent. [checked] is null until the
 * setting is read: the row then shows an invisible switch and a tap does nothing, so no default reads as the user's (#921).
 */
@Composable
internal fun SwitchRow(
    title: Int,
    summary: Int,
    checked: Boolean?,
    onChange: (Boolean) -> Unit,
) {
    ListItem(
        supportingContent = { Text(stringResource(summary)) },
        trailingContent = { LoadingSwitch(checked) },
        modifier =
            checked?.let { Modifier.toggleable(value = it, role = Role.Switch, onValueChange = onChange) } ?: Modifier,
    ) {
        Text(stringResource(title))
    }
}
