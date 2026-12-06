package app.mailcrane.settings

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.Icon
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.ui.components.AccountDot
import app.mailcrane.ui.text.ltrDirection
import app.mailcrane.ui.text.ownDirection

/** Up to this many accounts show as rows on the top level; more collapse into one "Accounts (N)" row (#774). */
const val ACCOUNT_ROWS_MAX = 4

/**
 * The saved accounts at the top of Settings (M4-01, #774), with Add. Tapping a row opens that account's own page
 * ([onOpen], #396), where it can be removed. With more than [ACCOUNT_ROWS_MAX], one "Accounts (N)" row opens the
 * whole list ([onShowAll]). The address shows under the name only when it differs.
 */
@Composable
internal fun AccountsSection(
    accounts: List<AccountSummary>,
    onAdd: () -> Unit,
    onOpen: (Long) -> Unit = {},
    onShowAll: () -> Unit = {},
) {
    Column(Modifier.fillMaxWidth().testTag("accounts-section")) {
        SectionHeading(R.string.accounts_title)
        if (accounts.size > ACCOUNT_ROWS_MAX) {
            OpeningRow(
                title = stringResource(R.string.settings_accounts_count, accounts.size),
                summary = null,
                onClick = onShowAll,
                modifier = Modifier.testTag("accounts-all"),
            )
        } else {
            AccountRows(accounts, onOpen)
        }
        AddAccountRow(onAdd)
    }
}

/**
 * "Add account" as a full-width row with the account icon (#1283), as other mail apps have it. It starts setup, a
 * screen of its own, so it has no chevron but reads as a button.
 */
@Composable
internal fun AddAccountRow(onAdd: () -> Unit) {
    ListItem(
        leadingContent = {
            Icon(
                painterResource(R.drawable.ic_mc_account),
                contentDescription = null,
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        },
        headlineContent = { Text(stringResource(R.string.accounts_add)) },
        modifier = Modifier.clickable(role = Role.Button, onClick = onAdd).testTag("accounts-add"),
    )
}

/** One row per account, each opening its page. */
@Composable
internal fun AccountRows(
    accounts: List<AccountSummary>,
    onOpen: (Long) -> Unit,
) {
    val openLabel = stringResource(R.string.accounts_open_settings)
    accounts.forEach { account ->
        ListItem(
            leadingContent = { AccountDot(account.color.toInt()) },
            // Without a name of its own, the headline is the address: LTR (#1449).
            headlineContent = {
                Text(
                    accountName(account),
                    style = if (showsAddressApart(account)) ownDirection() else ltrDirection(),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            },
            supportingContent =
                if (showsAddressApart(account)) {
                    { Text(account.email, style = ltrDirection(), maxLines = 1, overflow = TextOverflow.Ellipsis) }
                } else {
                    null
                },
            trailingContent = { Chevron() },
            modifier =
                Modifier
                    .clickable(onClickLabel = openLabel) { onOpen(account.id) }
                    .testTag("account-row-${account.id}"),
        )
    }
}
