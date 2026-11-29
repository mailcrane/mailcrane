package app.mailcrane.settings.groups

import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.settings.AccountRows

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
        TextButton(onClick = onAdd, modifier = Modifier.padding(horizontal = 8.dp)) {
            Text(stringResource(R.string.accounts_add))
        }
    }
}
