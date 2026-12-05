package app.mailcrane

import app.mailcrane.core.AccountSummary
import app.mailcrane.ui.account.AccountsState
import org.junit.Assert.assertEquals
import org.junit.Test

/** #1324: a tap on a removed account's notification or widget row opens nothing. */
class OpenRequestForTest {
    private fun acct(id: Long) = AccountSummary(id, "a$id@example.org", "A$id")

    @Test
    fun everyCase() {
        val loaded = AccountsState(accounts = listOf(acct(1), acct(7)), currentId = 1)
        // Hand-written: (request's account, accounts state) to what happens.
        val cases =
            listOf(
                Triple(7L, AccountsState(), OpenRequestAction.Wait),
                Triple(7L, AccountsState(loadFailed = true), OpenRequestAction.Wait),
                Triple(7L, loaded.copy(loadFailed = true), OpenRequestAction.Wait),
                Triple(7L, loaded, OpenRequestAction.Open),
                Triple(1L, loaded, OpenRequestAction.Open),
                Triple(5L, loaded, OpenRequestAction.AccountGone),
                Triple(5L, AccountsState(accounts = emptyList()), OpenRequestAction.AccountGone),
            )
        for ((account, state, expected) in cases) {
            assertEquals("account $account, $state", expected, openRequestFor(account, state))
        }
    }
}
