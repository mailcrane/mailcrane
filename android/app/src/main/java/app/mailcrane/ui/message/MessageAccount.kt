package app.mailcrane.ui.message

import app.mailcrane.core.AccountSummary
import app.mailcrane.core.FolderSummary
import app.mailcrane.core.MessageDetail
import app.mailcrane.core.UnsubscribeMailto
import app.mailcrane.ui.compose.ComposePrefill

/** The longest body the unsubscribe dialog sends with one tap; a longer one goes through compose (#1089 review). */
internal const val MAX_DIRECT_BODY = 200

/**
 * The open message's own account (#1785), when its id names one of [accounts]. Null for a message with no account
 * yet (0) or one whose account was removed: nothing is then sent on its behalf, and the screen's account never stands
 * in. The id decides, never the address: two accounts may share one.
 */
internal fun knownAccountOf(
    message: MessageDetail,
    accounts: List<AccountSummary>,
): AccountSummary? = message.accountId.takeIf { it > 0 }?.let { id -> accounts.firstOrNull { it.id == id } }

/**
 * Whether [message]'s own account can send its unsubscribe email (#3162): false for one that can't send (a
 * device-only account), whose sender's page is then offered first; true when the account isn't known, as before.
 */
internal fun canEmailUnsubscribe(
    message: MessageDetail,
    accounts: List<AccountSummary>,
): Boolean = knownAccountOf(message, accounts)?.canSend ?: true

/**
 * An unsubscribe email the dialog can send with one tap (#1057): from [accountId], whose address is [from], with
 * [prefill], which Edit opens in compose with that account as From.
 */
internal data class DirectUnsubscribe(
    val accountId: Long,
    val from: String,
    val prefill: ComposePrefill,
)

/**
 * What the dialog's Send sends for [message] (#1785): always from the message's own account, wherever it was opened
 * (a search of every account, All inboxes). Null, so the dialog's Unsubscribe opens compose, when that account isn't
 * known, can't send (a device-only account: compose then offers one that can), or the body is longer than
 * [MAX_DIRECT_BODY].
 */
internal fun directUnsubscribeFor(
    message: MessageDetail,
    mailto: UnsubscribeMailto,
    accounts: List<AccountSummary>,
): DirectUnsubscribe? {
    val account = knownAccountOf(message, accounts)?.takeIf { it.canSend } ?: return null
    val body = mailto.body.orEmpty()
    if (body.length > MAX_DIRECT_BODY) return null
    val subject = unsubscribeSubject(mailto.subject)
    return DirectUnsubscribe(account.id, account.email, ComposePrefill(mailto.address, subject, body, account.id))
}

/**
 * The subject an unsubscribe email is sent with, by one tap or through compose: the list's own, else "unsubscribe" for
 * a missing or blank one (#1089 review). That's the word list servers act on (RFC 2369 §3.2's examples), so it isn't
 * translated.
 */
internal fun unsubscribeSubject(subject: String?): String = subject?.takeIf { it.isNotBlank() } ?: "unsubscribe"

/**
 * The folders read for [messageAccount], from [read] (the account they were read for, and the list): null while
 * they're read, or when [read] is still another account's, so that account's list never shows for this message,
 * not even for the frame before the next read starts (#1853 review).
 */
internal fun foldersReadFor(
    messageAccount: Long,
    read: Pair<Long, List<FolderSummary>>?,
): List<FolderSummary>? = read?.takeIf { it.first == messageAccount }?.second

/**
 * The folders [message] can be moved among (#1786), from its own account: [screenFolders] when that's the screen's
 * [screenAccount], else [ownFolders], read for the message's account (none while they're read). A message with no
 * account yet (0) gets the screen's folders only if it's in one of them, as before; otherwise none, so Move is hidden
 * rather than moving it to another account's folder.
 */
internal fun moveFoldersFor(
    message: MessageDetail,
    screenAccount: Long,
    screenFolders: List<FolderSummary>,
    ownFolders: List<FolderSummary>?,
): List<FolderSummary> =
    when {
        message.accountId == screenAccount -> screenFolders
        message.accountId > 0 -> ownFolders.orEmpty()
        screenFolders.any { it.id == message.folderId } -> screenFolders
        else -> emptyList()
    }

/**
 * The account Create rule files [message]'s rule under (#1856): its own, wherever it was opened. The screen's
 * [screenAccount] for its own message; another account's when that is one of [accounts]; null, so the action is
 * hidden, when that account was removed. A message with no account yet (0) uses the screen's only if it's in one of
 * [screenFolders], as [moveFoldersFor] does, else null: never another account's rules by guess.
 */
internal fun ruleAccountFor(
    message: MessageDetail,
    screenAccount: Long,
    screenFolders: List<FolderSummary>,
    accounts: List<AccountSummary>,
): Long? =
    when {
        message.accountId == screenAccount -> screenAccount
        message.accountId > 0 -> message.accountId.takeIf { id -> accounts.any { it.id == id } }
        screenFolders.any { it.id == message.folderId } -> screenAccount
        else -> null
    }

/**
 * The folder a failed follow found [failed]'s message in (#1856), looked up in the message's own account's folders:
 * [screenFolders] for the screen's own account (or none known), else [ownFolders], read for that account (none while
 * they're read). Null when that account has no such folder, so the generic error shows.
 */
internal fun movedToFolder(
    failed: MessageState.Failed,
    screenAccount: Long,
    screenFolders: List<FolderSummary>,
    ownFolders: List<FolderSummary>?,
): FolderSummary? {
    val id = failed.movedTo ?: return null
    val list =
        if (failed.account == null || failed.account == screenAccount) screenFolders else ownFolders.orEmpty()
    return list.firstOrNull { it.id == id }
}
