package app.mailcrane.ui.message

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.exclude
import androidx.compose.foundation.layout.onConsumedWindowInsetsChanged
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsPropertyKey
import androidx.compose.ui.semantics.SemanticsPropertyReceiver
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.FolderSummary
import app.mailcrane.ui.components.tapThroughFling
import app.mailcrane.ui.folders.folderIcon
import app.mailcrane.ui.folders.folderName

/** What the message toolbar's buttons do. */
data class MessageActions(
    val onArchive: () -> Unit = {},
    val onDelete: () -> Unit = {},
    val onMarkUnread: () -> Unit = {},
    /** "Mark as read", for an unread message (M4-15); when set it takes the place of "Mark as unread". */
    val onMarkRead: (() -> Unit)? = null,
    val onToggleFlag: () -> Unit = {},
    val onMove: (Long) -> Unit = {},
    /** Opens the snooze picker; null hides the button. */
    val onSnooze: (() -> Unit)? = null,
    /** "Create rule from this message"; null hides it. */
    val onCreateRule: (() -> Unit)? = null,
    /** Opens the sheet that blocks the sender (#3025); null (nobody to block) hides it. */
    val onBlockSender: (() -> Unit)? = null,
    /** Opens the colour flags sheet (#262); null hides it. */
    val onColourFlags: (() -> Unit)? = null,
    /** Shares the message's subject and text (#1407); null (the body isn't downloaded) hides it. */
    val onShare: (() -> Unit)? = null,
    /** Prints the message (#1407); null (the body isn't downloaded) hides it. */
    val onPrint: (() -> Unit)? = null,
)

/** The toolbar's own actions, in the bar's order; they move into More when the bar is too narrow (#1458). */
enum class ToolbarItem { ARCHIVE, DELETE, READ, SNOOZE, STAR }

/** Which actions stay in a narrow bar, first to last: Snooze is the first to move into More (#1458). */
private val TOOLBAR_PRIORITY =
    listOf(ToolbarItem.ARCHIVE, ToolbarItem.DELETE, ToolbarItem.READ, ToolbarItem.STAR, ToolbarItem.SNOOZE)

/** Material's `TopAppBar` pads its navigation icon and its actions by 4 dp at each edge. */
private val BAR_EDGE = 4.dp

/** An [IconButton]'s touch target: the Back button's and each action's slot. */
private val BAR_BUTTON = 48.dp

/**
 * How many 48 dp actions fit in a reader top bar [barWidth] wide beside a 48 dp Back button. Material's `TopAppBar`
 * measures the actions first and gives Back what's left, so one too many squeezes Back below 48 dp (#1458). Worked
 * out in whole pixels at [density], as the layout rounds each button and edge, so a bar that fits on paper but is a
 * pixel short (48 dp is 142.8 px at 2.975) doesn't squeeze Back by a fraction.
 */
internal fun toolbarSlots(
    barWidth: Dp,
    density: Density = Density(1f),
): Int =
    with(density) {
        val button = BAR_BUTTON.roundToPx()
        // A hair of slack, so a width that came from whole pixels isn't floored a pixel short.
        val room = (barWidth.toPx() + 0.01f).toInt() - 2 * BAR_EDGE.roundToPx() - button
        if (room < button) 0 else room / button
    }

/**
 * Gives [content] the width a top bar placed here has for its own content: the width offered, less the side
 * insets the bar pads itself by (the system bars, such as the navigation bar in landscape). Only the insets no
 * ancestor consumed count, as the bar pads only by those: in a two-pane host that already padded for them, the
 * pane's full width is the bar's (#1458, #1757). The first frame counts them all, so it errs towards More. Pass
 * the bar the same [windowInsets].
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun WithTopBarWidth(
    windowInsets: WindowInsets = TopAppBarDefaults.windowInsets,
    content: @Composable (barWidth: Dp) -> Unit,
) {
    var consumed by remember { mutableStateOf(WindowInsets(0, 0, 0, 0)) }
    BoxWithConstraints(Modifier.onConsumedWindowInsetsChanged { consumed = it }) {
        val density = LocalDensity.current
        val direction = LocalLayoutDirection.current
        val insets = windowInsets.exclude(consumed)
        val sides = with(density) { (insets.getLeft(density, direction) + insets.getRight(density, direction)).toDp() }
        content(maxWidth - sides)
    }
}

/**
 * Splits the [visible] actions (in the bar's order) between the bar and the top of the More menu, given the
 * [slots] from [toolbarSlots] and the [menuItems] More holds anyway (Move to…, Colour flags, Create rule,
 * Block sender, Share, Print). When they
 * all fit, with More beside them if it has items, nothing moves. Otherwise More takes a slot, the rest go to the
 * actions first in [TOOLBAR_PRIORITY], and the others head the menu in that order (#1458).
 */
internal fun splitToolbar(
    slots: Int,
    visible: List<ToolbarItem>,
    menuItems: Int,
): Pair<List<ToolbarItem>, List<ToolbarItem>> {
    val needed = visible.size + if (menuItems > 0) 1 else 0
    if (needed <= slots) return visible to emptyList()
    val kept = TOOLBAR_PRIORITY.filter { it in visible }.take((slots - 1).coerceAtLeast(0)).toSet()
    return visible.filter { it in kept } to TOOLBAR_PRIORITY.filter { it in visible && it !in kept }
}

/** The Flag button's star: filled when the message is flagged, so shape and not only colour shows it (#1370). */
internal fun flagIcon(flagged: Boolean): Int = if (flagged) R.drawable.ic_mc_star_filled else R.drawable.ic_mc_star

/**
 * The read button's envelope: open for "Mark as read", closed for "Mark as unread", so the button visibly changes
 * when a delayed mark-read lands (#511). The selection bar uses the same pair (#1370).
 */
internal fun readIcon(offersMarkRead: Boolean): Int =
    if (offersMarkRead) R.drawable.ic_mc_mail_open else R.drawable.ic_mc_mail

/** The drawable an action's icon draws; for tests only, since TalkBack reads the label (#1370). */
internal val DrawnIconKey = SemanticsPropertyKey<Int>("DrawnIcon")
internal var SemanticsPropertyReceiver.drawnIcon by DrawnIconKey

/** One toolbar action, as the bar or the More menu shows it. [tint] null keeps the content colour. */
private class ToolbarAction(
    val icon: Int,
    val label: Int,
    val enabled: Boolean,
    val onClick: () -> Unit,
    val tint: Color? = null,
)

/**
 * The toolbar actions for an open message: archive, delete, mark read or unread, snooze and flag, then "Move to…",
 * Colour flags, Create rule and Block sender in the overflow menu. [moveTargets] are the folders the message can move to. In a
 * bar [barWidth] wide, the actions that don't fit beside Back head the menu instead, so every control keeps 48 dp
 * (#1458). While the message is [waking] from snooze, Snooze is disabled until it lands (#431). While this copy is
 * [locked] by the wake (the core's `copy_locked`), Archive, Delete, Move and Block sender are too (#504): the core would refuse
 * them. Other copies of a waking message, such as Gmail's All Mail, can still move.
 */
@Composable
fun RowScope.MessageToolbarActions(
    flagged: Boolean,
    moveTargets: List<FolderSummary>,
    actions: MessageActions,
    barWidth: Dp,
    waking: Boolean = false,
    locked: Boolean = false,
) {
    var menuOpen by rememberSaveable { mutableStateOf(false) }
    var picking by rememberSaveable { mutableStateOf(false) }
    val markRead = actions.onMarkRead
    val all = mutableMapOf<ToolbarItem, ToolbarAction>()
    all[ToolbarItem.ARCHIVE] =
        ToolbarAction(R.drawable.ic_mc_archive, R.string.message_archive, !locked, actions.onArchive)
    all[ToolbarItem.DELETE] = ToolbarAction(R.drawable.ic_mc_trash, R.string.message_delete, !locked, actions.onDelete)
    all[ToolbarItem.READ] =
        ToolbarAction(
            icon = readIcon(offersMarkRead = markRead != null),
            label = if (markRead != null) R.string.message_mark_read else R.string.message_mark_unread,
            enabled = true,
            onClick = markRead ?: actions.onMarkUnread,
        )
    actions.onSnooze?.let {
        all[ToolbarItem.SNOOZE] = ToolbarAction(R.drawable.ic_mc_snooze, R.string.message_snooze, !waking, it)
    }
    all[ToolbarItem.STAR] =
        ToolbarAction(
            icon = flagIcon(flagged),
            label = if (flagged) R.string.message_unflag else R.string.message_flag,
            enabled = true,
            onClick = actions.onToggleFlag,
            // Flagged is shown by the star's shape and colour (#1370), and announced by the label, which changes.
            tint = if (flagged) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
        )
    val menuItems =
        listOfNotNull(
            moveTargets.ifEmpty { null },
            actions.onColourFlags,
            actions.onCreateRule,
            actions.onBlockSender,
            actions.onShare,
            actions.onPrint,
        ).size
    // Worked out again at every width (rotation, split screen, the two-pane reader), never remembered.
    val (inBar, inMenu) =
        splitToolbar(
            toolbarSlots(barWidth, LocalDensity.current),
            ToolbarItem.entries.filter {
                it in
                    all
            },
            menuItems,
        )
    for (item in inBar) {
        val action = all.getValue(item)
        IconButton(onClick = action.onClick, enabled = action.enabled) {
            ActionIcon(action, stringResource(action.label))
        }
    }
    // More whenever its menu has something in it, not only when there are folders to move to (#1458).
    val hasMenu = inMenu.isNotEmpty() || menuItems > 0
    if (hasMenu) {
        IconButton(onClick = { menuOpen = true }) {
            Icon(painterResource(R.drawable.ic_mc_more), contentDescription = stringResource(R.string.message_more))
        }
        DropdownMenu(expanded = menuOpen, onDismissRequest = { menuOpen = false }) {
            for (item in inMenu) {
                val action = all.getValue(item)
                // The same label, icon and enabled rule as in the bar; a flagged one reads "Remove flag" (#1458).
                DropdownMenuItem(
                    text = { Text(stringResource(action.label)) },
                    leadingIcon = { ActionIcon(action, contentDescription = null) },
                    enabled = action.enabled,
                    onClick = {
                        menuOpen = false
                        action.onClick()
                    },
                )
            }
            if (moveTargets.isNotEmpty()) {
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.message_move)) },
                    leadingIcon = { Icon(painterResource(R.drawable.ic_mc_folder), contentDescription = null) },
                    enabled = !locked,
                    onClick = {
                        menuOpen = false
                        picking = true
                    },
                )
            }
            actions.onColourFlags?.let { open ->
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.colour_flags_action)) },
                    leadingIcon = { Icon(painterResource(R.drawable.ic_mc_label), contentDescription = null) },
                    onClick = {
                        menuOpen = false
                        open()
                    },
                )
            }
            actions.onCreateRule?.let { create ->
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.rules_create_from_message)) },
                    // An icon like "Move to…", so the labels line up (#393); the label says what it does.
                    leadingIcon = { Icon(painterResource(R.drawable.ic_mc_filter), contentDescription = null) },
                    onClick = {
                        menuOpen = false
                        create()
                    },
                )
            }
            actions.onBlockSender?.let { block ->
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.block_sender_action)) },
                    leadingIcon = { Icon(painterResource(R.drawable.ic_mc_shield), contentDescription = null) },
                    // It moves the message to Trash, as Delete does.
                    enabled = !locked,
                    onClick = {
                        menuOpen = false
                        block()
                    },
                )
            }
            actions.onShare?.let { share ->
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.message_share)) },
                    leadingIcon = { Icon(painterResource(R.drawable.ic_mc_share), contentDescription = null) },
                    onClick = {
                        menuOpen = false
                        share()
                    },
                )
            }
            actions.onPrint?.let { print ->
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.message_print)) },
                    leadingIcon = { Icon(painterResource(R.drawable.ic_mc_print), contentDescription = null) },
                    onClick = {
                        menuOpen = false
                        print()
                    },
                )
            }
        }
    }
    // A menu left open when it emptied (a resize) closes, so it doesn't open by itself when it fills again.
    LaunchedEffect(hasMenu) { if (!hasMenu) menuOpen = false }
    if (picking) {
        MoveDialog(
            folders = moveTargets,
            onPick = {
                picking = false
                actions.onMove(it)
            },
            onDismiss = { picking = false },
        )
    }
}

/** [action]'s icon, in its tint when it has one, else the bar's or the menu's content colour. */
@Composable
private fun ActionIcon(
    action: ToolbarAction,
    contentDescription: String?,
) {
    Icon(
        painter = painterResource(action.icon),
        contentDescription = contentDescription,
        modifier = Modifier.semantics { drawnIcon = action.icon },
        tint = action.tint ?: LocalContentColor.current,
    )
}

/** Picks the folder to move the message to. */
@Composable
internal fun MoveDialog(
    folders: List<FolderSummary>,
    onPick: (Long) -> Unit,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.message_move_title)) },
        text = {
            LazyColumn(flingBehavior = tapThroughFling()) {
                items(items = folders, key = { it.id }) { folder ->
                    ListItem(
                        leadingContent = { Icon(painterResource(folderIcon(folder.role)), contentDescription = null) },
                        modifier =
                            Modifier
                                .clickable { onPick(folder.id) }
                                .semantics { role = Role.Button },
                    ) {
                        Text(folderName(folder))
                    }
                }
            }
        },
        confirmButton = {},
        dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.message_move_cancel)) } },
    )
}
