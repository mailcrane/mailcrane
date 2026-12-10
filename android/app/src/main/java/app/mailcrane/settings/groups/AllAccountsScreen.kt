package app.mailcrane.settings.groups

import androidx.compose.runtime.Composable
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.settings.AccountRows
import app.mailcrane.settings.AddAccountRow

/** Every account, opened from "Accounts (N)" when there are more than fit on the top level (#774). */
@Composable
internal fun AllAccountsScreen(
    accounts: List<AccountSummary>,
    onAdd: () -> Unit,
    onOpen: (Long) -> Unit,
    onBack: () -> Unit,
) {
    GroupScaffold(R.string.accounts_title, onBack) {
        AccountRows(accounts, onOpen)
        AddAccountRow(onAdd)
    }
}
