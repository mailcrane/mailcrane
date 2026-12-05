package app.mailcrane

import app.mailcrane.ui.account.AccountsState

/** What [MainActivity] does with an open request from a notification or the widget (#1324). */
enum class OpenRequestAction {
    /** The accounts aren't known yet, or couldn't be read: keep the request until they are. */
    Wait,

    /** The account is on this device: show it, and the message opens there. */
    Open,

    /** The account was removed: drop the request and say so, once. */
    AccountGone,
}

/** Decides what an open request for [accountId] does, given the accounts as [accounts] knows them. */
fun openRequestFor(
    accountId: Long,
    accounts: AccountsState,
): OpenRequestAction {
    val listed = accounts.accounts
    return when {
        listed == null || accounts.loadFailed -> OpenRequestAction.Wait
        listed.any { it.id == accountId } -> OpenRequestAction.Open
        else -> OpenRequestAction.AccountGone
    }
}
