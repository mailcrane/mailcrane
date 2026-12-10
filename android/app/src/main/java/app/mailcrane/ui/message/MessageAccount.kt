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
