package app.mailcrane.ui.message

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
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
    /** Opens the colour flags sheet (#262); null hides it. */
    val onColourFlags: (() -> Unit)? = null,
)

/**
 * The toolbar actions for an open message: archive, delete, mark unread, flag, and "Move to…" in
 * the overflow menu. [moveTargets] are the folders the message can move to. While the message is
 * [waking] from snooze, Snooze is disabled until it lands (#431). While this copy is [locked] by
 * the wake (the core's `copy_locked`), Archive, Delete and Move are too (#504): the core would
 * refuse them. Other copies of a waking message, such as Gmail's All Mail, can still move.
 */
@Composable
fun RowScope.MessageToolbarActions(
    flagged: Boolean,
    moveTargets: List<FolderSummary>,
    actions: MessageActions,
    waking: Boolean = false,
    locked: Boolean = false,
) {
    var menuOpen by rememberSaveable { mutableStateOf(false) }
    var picking by rememberSaveable { mutableStateOf(false) }
    IconButton(onClick = actions.onArchive, enabled = !locked) {
        Icon(painterResource(R.drawable.ic_mc_archive), contentDescription = stringResource(R.string.message_archive))
    }
    IconButton(onClick = actions.onDelete, enabled = !locked) {
        Icon(painterResource(R.drawable.ic_mc_trash), contentDescription = stringResource(R.string.message_delete))
    }
    val markRead = actions.onMarkRead
    IconButton(onClick = markRead ?: actions.onMarkUnread) {
        Icon(
            // An open envelope for Mark as read, the closed one for Mark as unread, so the button visibly
            // changes when a delayed mark-read lands (#511).
            painter = painterResource(if (markRead != null) R.drawable.ic_mc_mail_open else R.drawable.ic_mc_mail),
            contentDescription =
                stringResource(if (markRead != null) R.string.message_mark_read else R.string.message_mark_unread),
        )
    }
    actions.onSnooze?.let { snooze ->
        IconButton(onClick = snooze, enabled = !waking) {
            Icon(painterResource(R.drawable.ic_mc_snooze), contentDescription = stringResource(R.string.message_snooze))
        }
    }
    IconButton(onClick = actions.onToggleFlag) {
        Icon(
            painter = painterResource(R.drawable.ic_mc_star),
            contentDescription = stringResource(if (flagged) R.string.message_unflag else R.string.message_flag),
            // Flagged is shown by colour and announced by the label, which changes with it.
            tint = if (flagged) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
    if (moveTargets.isNotEmpty()) {
        IconButton(onClick = { menuOpen = true }) {
            Icon(painterResource(R.drawable.ic_mc_more), contentDescription = stringResource(R.string.message_more))
        }
        DropdownMenu(expanded = menuOpen, onDismissRequest = { menuOpen = false }) {
            DropdownMenuItem(
                text = { Text(stringResource(R.string.message_move)) },
                leadingIcon = { Icon(painterResource(R.drawable.ic_mc_folder), contentDescription = null) },
                enabled = !locked,
                onClick = {
                    menuOpen = false
                    picking = true
                },
            )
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
        }
    }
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
