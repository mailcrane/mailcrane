package app.mailcrane.ui.folders

import android.content.res.Resources
import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalDrawerSheet
import androidx.compose.material3.NavigationDrawerItem
import androidx.compose.material3.NavigationDrawerItemDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.SemanticsPropertyKey
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.text
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.LineBreak
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.UNIFIED_FOLDER_ID
import app.mailcrane.ui.components.AccountDot
import app.mailcrane.ui.components.tapThroughFling
import app.mailcrane.ui.text.isolate
import app.mailcrane.ui.text.ltrDirection

/** Indent per nesting level. */
private val INDENT_STEP = 16.dp

/** Deeper folders are indented no further, so their names stay readable on a phone. */
private const val MAX_INDENT_LEVELS = 4

/** Unread counts above this show as "999+". */
private const val MAX_BADGE_COUNT = 999u

/** The drawer's content: the account's folders, in the core's order, with [selectedFolderId] highlighted. */
@Composable
fun FolderDrawer(
    folders: List<FolderSummary>,
    selectedFolderId: Long?,
    onSelect: (Long) -> Unit,
    modifier: Modifier = Modifier,
    onOpenSettings: (() -> Unit)? = null,
    onOpenLocalDrafts: (() -> Unit)? = null,
    outboxCount: Int = 0,
    onOpenOutbox: (() -> Unit)? = null,
    /** Opens "Manage folders" (M4-22); null hides the item. */
    onManageFolders: (() -> Unit)? = null,
    accounts: List<AccountSummary> = emptyList(),
    currentAccountId: Long? = null,
    onSwitchAccount: (Long) -> Unit = {},
    unifiedUnread: Int = 0,
    /** Always visible beside the list (wide windows, M4-13) rather than sliding in. */
    permanent: Boolean = false,
) {
    val sheet: @Composable (@Composable androidx.compose.foundation.layout.ColumnScope.() -> Unit) -> Unit =
        if (permanent) {
            { content ->
                androidx.compose.material3.PermanentDrawerSheet(modifier = modifier.width(300.dp), content = content)
            }
        } else {
            { content -> ModalDrawerSheet(modifier = modifier, content = content) }
        }
    sheet {
        // One scrolling list for everything. The folders used to get only the height left over by
        // the rows around them, which in landscape (several accounts, a short window) was none, so
        // the permanent pane showed "Folders" with nothing under it (#336).
        LazyColumn(Modifier.fillMaxSize().testTag("drawer-list"), flingBehavior = tapThroughFling()) {
            // With several accounts (M4-01): switch between them, or see every inbox together.
            if (accounts.size > 1) {
                item(key = "accounts-title") {
                    Text(
                        text = stringResource(R.string.accounts_title),
                        style = MaterialTheme.typography.titleSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(horizontal = 28.dp, vertical = 12.dp).semantics { heading() },
                    )
                }
                items(items = accounts, key = { "account-${it.id}" }) { account ->
                    NavigationDrawerItem(
                        label = {
                            // Padding, so a wrapped address grows the row past its 56 dp minimum (#1338).
                            Column(Modifier.padding(vertical = 8.dp)) {
                                AddressText(account.email)
                                // Its sign-in expired (#663): the inbox shows the way back.
                                if (account.needsSignIn) {
                                    Text(
                                        stringResource(R.string.account_needs_sign_in),
                                        style = MaterialTheme.typography.bodySmall,
                                        color = MaterialTheme.colorScheme.error,
                                    )
                                }
                            }
                        },
                        icon = { AccountDot(account.color.toInt()) },
                        selected = account.id == currentAccountId && selectedFolderId != UNIFIED_FOLDER_ID,
                        onClick = { onSwitchAccount(account.id) },
                        modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding),
                    )
                }
                item(key = "all-inboxes") {
                    NavigationDrawerItem(
                        label = { Text(stringResource(R.string.all_inboxes)) },
                        icon = { Icon(painterResource(R.drawable.ic_mc_inbox), contentDescription = null) },
                        badge = { if (unifiedUnread > 0) Text(unifiedUnread.toString()) },
                        selected = selectedFolderId == UNIFIED_FOLDER_ID,
                        onClick = { onSelect(UNIFIED_FOLDER_ID) },
                        modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding),
                    )
                    HorizontalDivider(Modifier.padding(horizontal = 28.dp, vertical = 8.dp))
                }
            }
            item(key = "folders-title") {
                Text(
                    text = stringResource(R.string.folders_title),
                    style = MaterialTheme.typography.titleSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(horizontal = 28.dp, vertical = 16.dp).semantics { heading() },
                )
            }
            items(items = folders, key = { it.id }) { folder ->
                FolderItem(
                    folder = folder,
                    selected = folder.id == selectedFolderId,
                    onClick = { onSelect(folder.id) },
                )
            }
            if (onOpenSettings != null || onOpenLocalDrafts != null) {
                item(key = "actions-divider") { HorizontalDivider(Modifier.padding(horizontal = 28.dp)) }
            }
            if (onOpenOutbox != null && outboxCount > 0) {
                item(key = "outbox") {
                    NavigationDrawerItem(
                        label = { Text(stringResource(R.string.outbox_title)) },
                        icon = { Icon(painterResource(R.drawable.ic_mc_sent), contentDescription = null) },
                        badge = { Text(outboxCount.toString()) },
                        selected = false,
                        onClick = onOpenOutbox,
                        modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding),
                    )
                }
            }
            if (onManageFolders != null) {
                item(key = "manage-folders") {
                    NavigationDrawerItem(
                        label = { Text(stringResource(R.string.folders_manage)) },
                        icon = { Icon(painterResource(R.drawable.ic_mc_folder), contentDescription = null) },
                        selected = false,
                        onClick = onManageFolders,
                        modifier =
                            Modifier.padding(NavigationDrawerItemDefaults.ItemPadding).testTag("manage-folders-item"),
                    )
                }
            }
            if (onOpenLocalDrafts != null) {
                item(key = "local-drafts") {
                    NavigationDrawerItem(
                        label = { Text(stringResource(R.string.local_drafts_title)) },
                        icon = { Icon(painterResource(R.drawable.ic_mc_drafts), contentDescription = null) },
                        selected = false,
                        onClick = onOpenLocalDrafts,
                        modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding),
                    )
                }
            }
            if (onOpenSettings != null) {
                item(key = "settings") {
                    NavigationDrawerItem(
                        label = { Text(stringResource(R.string.settings_title)) },
                        icon = { Icon(painterResource(R.drawable.ic_mc_settings), contentDescription = null) },
                        selected = false,
                        onClick = onOpenSettings,
                        modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding).padding(vertical = 8.dp),
                    )
                }
            }
        }
    }
}

@Composable
private fun FolderItem(
    folder: FolderSummary,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val name = folderName(folder)
    val unread = folder.unreadCount.coerceAtMost(Int.MAX_VALUE.toUInt()).toInt()
    // TalkBack reads one line, e.g. "Inbox, 3 unread"; the visible label and badge stay silent.
    val description =
        if (unread > 0) pluralStringResource(R.plurals.folder_a11y_unread, unread, isolate(name), unread) else name
    val indent = INDENT_STEP * folder.depth.coerceAtMost(MAX_INDENT_LEVELS.toUInt()).toInt()
    NavigationDrawerItem(
        label = {
            Text(
                text = name,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.clearAndSetSemantics {},
            )
        },
        icon = { Icon(painterResource(folderIcon(folder.role)), contentDescription = null) },
        badge =
            if (folder.unreadCount > 0u) {
                { Text(unreadBadge(folder.unreadCount), modifier = Modifier.clearAndSetSemantics {}) }
            } else {
                null
            },
        selected = selected,
        onClick = onClick,
        modifier =
            Modifier
                .padding(NavigationDrawerItemDefaults.ItemPadding)
                .padding(start = indent)
                .semantics { contentDescription = description },
    )
}

/**
 * The name to show: the translated name for a standard folder, otherwise the server's decoded name, or "Unnamed
 * folder" when that shows nothing (#2871), numbered when the core says several siblings read alike (#2757).
 */
@Composable
fun folderName(folder: FolderSummary): String =
    folder.role?.let { stringResource(roleName(it)) } ?: unnamedIfBlank(folder.displayName) {
        if (folder.unnamedNumber > 0u) {
            stringResource(R.string.folder_unnamed_numbered, folder.unnamedNumber.toInt())
        } else {
            stringResource(R.string.folder_unnamed)
        }
    }

/** [folderName] outside composition, from [res]. */
internal fun folderName(
    folder: FolderSummary,
    res: Resources,
): String =
    folder.role?.let { res.getString(roleName(it)) } ?: unnamedIfBlank(folder.displayName) {
        if (folder.unnamedNumber > 0u) {
            res.getString(R.string.folder_unnamed_numbered, folder.unnamedNumber.toInt())
        } else {
            res.getString(R.string.folder_unnamed)
        }
    }

/**
 * A folder [name] as shown, or [unnamed] when it shows nothing (#2871): the core leaves the name empty when neither the
 * folder's name nor its server name shows anything, and a removed folder's name on a rule can be empty too.
 */
internal inline fun unnamedIfBlank(
    name: String,
    unnamed: () -> String,
): String = name.ifBlank(unnamed)

@StringRes
internal fun roleName(role: FolderRole): Int =
    when (role) {
        FolderRole.INBOX -> R.string.folder_inbox
        FolderRole.DRAFTS -> R.string.folder_drafts
        FolderRole.SENT -> R.string.folder_sent
        FolderRole.ARCHIVE -> R.string.folder_archive
        FolderRole.SPAM -> R.string.folder_spam
        FolderRole.TRASH -> R.string.folder_trash
        FolderRole.ALL_MAIL -> R.string.folder_all_mail
        FolderRole.STARRED -> R.string.folder_starred
        FolderRole.IMPORTANT -> R.string.folder_important
    }

@DrawableRes
internal fun folderIcon(role: FolderRole?): Int =
    when (role) {
        FolderRole.INBOX -> R.drawable.ic_mc_inbox
        FolderRole.DRAFTS -> R.drawable.ic_mc_drafts
        FolderRole.SENT -> R.drawable.ic_mc_sent
        FolderRole.ARCHIVE -> R.drawable.ic_mc_archive
        FolderRole.SPAM -> R.drawable.ic_mc_spam
        FolderRole.TRASH -> R.drawable.ic_mc_trash
        FolderRole.ALL_MAIL -> R.drawable.ic_mc_mail
        FolderRole.STARRED -> R.drawable.ic_mc_star
        FolderRole.IMPORTANT -> R.drawable.ic_mc_important
        null -> R.drawable.ic_mc_folder
    }

/**
 * Whether messages can be moved into this folder, as the core decides: not a virtual folder such as Gmail's Starred
 * or Important (#390), which the core also refuses as a move or rule target.
 */
val FolderSummary.takesMoves: Boolean
    get() = canTakeMoves

@Composable
private fun unreadBadge(count: UInt): String =
    if (count > MAX_BADGE_COUNT) {
        stringResource(R.string.folder_unread_overflow, MAX_BADGE_COUNT.toInt())
    } else {
        stringResource(R.string.folder_unread_count, count.toInt())
    }

/**
 * [email] with a zero-width space (U+200B) after its last `@` and before each `.` of the domain, so a long address
 * wraps there rather than mid-word (#1338): `a@b.example.org` becomes `a@\u200Bb\u200B.example\u200B.org`.
 * The last `@` only, since a quoted local part may hold one. An address with no `@` comes back unchanged. Only
 * ASCII positions get a space, so a surrogate pair is never split.
 */
internal fun breakableAddress(email: String): String {
    val at = email.lastIndexOf('@')
    if (at < 0) return email
    val domain = email.substring(at + 1).replace(".", "\u200B.")
    return email.substring(0, at + 1) + "\u200B" + domain
}

/**
 * An account address that wraps at its `@` and dots up to three lines, then ends in an ellipsis, never a silent cut
 * (#1338). TalkBack reads the plain address, without the zero-width spaces; tests read the layout through
 * [ShownAddressLayout].
 */
@Composable
internal fun AddressText(
    email: String,
    modifier: Modifier = Modifier,
) {
    val shown = remember(email) { breakableAddress(email) }
    // Not state: the semantics read it on demand, so a new layout needs no recomposition.
    val laidOut = remember { arrayOfNulls<TextLayoutResult>(1) }
    Text(
        text = shown,
        // Balanced lines: `fixtures@` over `example.org` rather than `fixtures@example` over `.org`; left to right
        // in an RTL layout too, as an address always is (#1449).
        style = ltrDirection().merge(TextStyle(lineBreak = LineBreak.Heading)),
        maxLines = 3,
        overflow = TextOverflow.Ellipsis,
        onTextLayout = { laidOut[0] = it },
        modifier =
            modifier.clearAndSetSemantics {
                text = AnnotatedString(email)
                this[ShownAddressLayout] = { laidOut[0] }
            },
    )
}

/**
 * The laid-out address of an [AddressText], for tests and the accessibility checks. Not `GetTextLayoutResult`: its
 * offsets are those of the zero-width-spaced text, not of the plain address the semantics give, so a service asking
 * for a character's bounds would get the wrong one.
 */
internal val ShownAddressLayout = SemanticsPropertyKey<() -> TextLayoutResult?>("ShownAddressLayout")
