package app.mailcrane.ui.messagelist

import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.ui.components.MailcraneTopBar
import app.mailcrane.ui.message.ToolbarItem
import app.mailcrane.ui.message.drawnIcon
import app.mailcrane.ui.message.flagIcon
import app.mailcrane.ui.message.readIcon
import app.mailcrane.ui.message.splitToolbar
import app.mailcrane.ui.message.toolbarSlots

/** What tapping and long-pressing rows, and the selection top bar, do (M4-14). */
data class SelectionHandlers(
    val onToggleMessage: (Long) -> Unit = {},
    val onToggleThread: (Long) -> Unit = {},
    val onClear: () -> Unit = {},
    val onAction: (BulkAction) -> Unit = {},
    val onMove: () -> Unit = {},
    /** Opens the colour flags sheet for the selection (#262). */
    val onColourFlags: () -> Unit = {},
    /** A long-press that may become a drag to select (#554). */
    val onDragStart: (RowTarget) -> Unit = {},
    /** The drag to select is over this row. */
    val onDragTo: (RowTarget) -> Unit = {},
    val onDragEnd: () -> Unit = {},
    /** TalkBack's "Select to here": selects from the row last tapped to this one. */
    val onSelectTo: (RowTarget) -> Unit = {},
    /** More's "Select all": selects every row loaded in the list (#1340). */
    val onSelectAll: () -> Unit = {},
)

/** The selection bar's own actions, in the bar's order; they move into More when the count needs the room (#1340). */
private val SELECTION_ITEMS = listOf(ToolbarItem.ARCHIVE, ToolbarItem.DELETE, ToolbarItem.READ)

/** The title's own padding in Material's `TopAppBar`: 4 dp each side of the text. */
private val TITLE_PADDING = 8.dp

/**
 * How many 48 dp actions (More among them) fit in a selection bar [barWidth] wide beside Clear, once the count's
 * text, [titleWidth] wide, has its room (#1340). The count comes first: an action moves into More before the
 * count is cut.
 */
internal fun selectionSlots(
    barWidth: Dp,
    titleWidth: Dp,
    density: Density,
): Int = toolbarSlots(barWidth - titleWidth - TITLE_PADDING, density)

/**
 * The top bar while rows are selected: the count (announced by TalkBack as it changes), Clear, and the
 * actions for every selected row. Read and Flag turn into Unread and Unflag when every selected row
 * already is read or flagged.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SelectionTopBar(
    state: MessageListState,
    handlers: SelectionHandlers,
) {
    val count = state.selectedCount
    val allRead = state.allSelectedRead
    val allFlagged = state.allSelectedFlagged
    val title = pluralStringResource(R.plurals.bulk_selected_count, count, count)
    val density = LocalDensity.current
    val direction = LocalLayoutDirection.current
    val measurer = rememberTextMeasurer()
    val titleStyle = MaterialTheme.typography.titleLarge
    var menuOpen by rememberSaveable { mutableStateOf(false) }
    BoxWithConstraints {
        val insets = TopAppBarDefaults.windowInsets
        val sides = with(density) { (insets.getLeft(density, direction) + insets.getRight(density, direction)).toDp() }
        val titleWidth =
            with(density) {
                measurer
                    .measure(title, titleStyle, maxLines = 1, softWrap = false)
                    .size.width
                    .toDp()
            }
        // Archive, Delete and Read stay while the count has room; the rest of the actions live in More (#1340).
        val (inBar, inMenu) =
            splitToolbar(selectionSlots(maxWidth - sides, titleWidth, density), SELECTION_ITEMS, menuItems = 1)
        val actions =
            mapOf(
                ToolbarItem.ARCHIVE to
                    BulkItem(R.drawable.ic_mc_archive, R.string.message_archive) {
                        handlers.onAction(BulkAction.ARCHIVE)
                    },
                ToolbarItem.DELETE to
                    BulkItem(R.drawable.ic_mc_trash, R.string.message_delete) { handlers.onAction(BulkAction.DELETE) },
                // The same icons as the reader's: an open envelope for "Mark as read" (#511, #1370).
                ToolbarItem.READ to
                    BulkItem(
                        readIcon(offersMarkRead = !allRead),
                        if (allRead) R.string.message_mark_unread else R.string.message_mark_read,
                    ) { handlers.onAction(if (allRead) BulkAction.UNREAD else BulkAction.READ) },
            )
        val menu =
            inMenu.map { actions.getValue(it) } +
                listOf(
                    // A filled star for "Remove flag", as in the reader (#1370).
                    BulkItem(flagIcon(allFlagged), if (allFlagged) R.string.message_unflag else R.string.message_flag) {
                        handlers.onAction(if (allFlagged) BulkAction.UNFLAG else BulkAction.FLAG)
                    },
                    BulkItem(R.drawable.ic_mc_folder, R.string.message_move, handlers.onMove),
                    BulkItem(R.drawable.ic_mc_label, R.string.colour_flags_action, handlers.onColourFlags),
                ) +
                // Hidden once every loaded row is selected: it would do nothing (#1340).
                listOfNotNull(
                    BulkItem(null, R.string.bulk_select_all, handlers.onSelectAll).takeUnless { state.allRowsSelected },
                )
        MailcraneTopBar(
            modifier = Modifier.testTag("selection-bar"),
            colors =
                TopAppBarDefaults.topAppBarColors(
                    containerColor = MaterialTheme.colorScheme.secondaryContainer,
                    titleContentColor = MaterialTheme.colorScheme.onSecondaryContainer,
                    navigationIconContentColor = MaterialTheme.colorScheme.onSecondaryContainer,
                    actionIconContentColor = MaterialTheme.colorScheme.onSecondaryContainer,
                ),
            title = {
                // Still one line with an ellipsis as a last resort (a 3-digit count at 200 % on 320 dp); the count
                // comes first in the plural, so the number stays (#1340).
                Text(
                    text = title,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                )
            },
            navigationIcon = {
                IconButton(onClick = handlers.onClear) {
                    Icon(
                        painterResource(R.drawable.ic_mc_close),
                        contentDescription = stringResource(R.string.bulk_clear),
                    )
                }
            },
            actions = {
                for (item in inBar) BarAction(actions.getValue(item))
                IconButton(onClick = { menuOpen = true }) {
                    Icon(
                        painterResource(R.drawable.ic_mc_more),
                        contentDescription = stringResource(R.string.message_more),
                    )
                }
                DropdownMenu(expanded = menuOpen, onDismissRequest = { menuOpen = false }) {
                    for (item in menu) {
                        DropdownMenuItem(
                            text = { Text(stringResource(item.label)) },
                            leadingIcon =
                                item.icon?.let { icon ->
                                    { Icon(painterResource(icon), null, Modifier.semantics { drawnIcon = icon }) }
                                },
                            onClick = {
                                menuOpen = false
                                item.onClick()
                            },
                        )
                    }
                }
            },
        )
    }
    // Selection ended (Clear, Back, an action): a menu left open doesn't come back with the next selection.
    LaunchedEffect(state.selecting) { if (!state.selecting) menuOpen = false }
}

/** One selection action, as the bar or the More menu shows it; [icon] null shows none in the menu. */
private class BulkItem(
    val icon: Int?,
    val label: Int,
    val onClick: () -> Unit,
)

@Composable
private fun BarAction(item: BulkItem) {
    IconButton(onClick = item.onClick) {
        val icon = item.icon ?: return@IconButton
        Icon(
            painter = painterResource(icon),
            contentDescription = stringResource(item.label),
            modifier = Modifier.semantics { drawnIcon = icon },
        )
    }
}

/** Asked before deleting selected messages that are already in Trash: that deletes them for good. */
@Composable
internal fun DeleteForGoodDialog(
    count: Int,
    onConfirm: () -> Unit,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(pluralStringResource(R.plurals.bulk_delete_forever_title, count, count)) },
        text = { Text(stringResource(R.string.bulk_delete_forever_text)) },
        confirmButton = {
            TextButton(onClick = onConfirm) {
                Text(stringResource(R.string.bulk_delete_forever_confirm), color = MaterialTheme.colorScheme.error)
            }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.message_move_cancel)) } },
    )
}

/** The bulk snackbar's text, e.g. "3 archived". */
internal fun bulkUndoLabel(kind: BulkUndoKind): Int =
    when (kind) {
        BulkUndoKind.ARCHIVED -> R.plurals.bulk_archived
        BulkUndoKind.DELETED -> R.plurals.bulk_deleted
        BulkUndoKind.DELETED_FOR_GOOD -> R.plurals.bulk_deleted_for_good
        BulkUndoKind.MOVED -> R.plurals.bulk_moved
        BulkUndoKind.COLOURED -> R.plurals.bulk_coloured
    }
