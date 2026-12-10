package app.mailcrane.settings.groups

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.AccountSummary
import app.mailcrane.settings.Chevron
import app.mailcrane.settings.SectionHeading
import app.mailcrane.settings.SettingsScreenId
import app.mailcrane.settings.accountName
import app.mailcrane.settings.openNotificationSettings
import app.mailcrane.settings.showsAddressApart
import app.mailcrane.ui.text.ltrDirection
import app.mailcrane.ui.text.ownDirection

/**
 * Notifications (#774): the notification switches, then sound and vibration for each account (#1503): one row per
 * account, in the account list's order, each opening that account's notification channel in the phone's settings,
 * as its page's Notifications row does. With no account, a line says they appear once one is added. UnifiedPush
 * moved to Advanced › Push wake-ups (#1282).
 */
@Composable
internal fun NotificationsScreen(
    sections: GroupSections,
    onBack: () -> Unit,
) {
    GroupScaffold(SettingsScreenId.Notifications.title, onBack) {
        Highlightable(listOf("notifications_enabled", "always_on_sync")) { sections.notifications() }
        Highlightable(listOf(ACCOUNT_NOTIFICATIONS_KEY)) { AccountNotificationRows(sections.accounts) }
    }
}

/** The header and one row per account, or the no-account line. */
@Composable
internal fun AccountNotificationRows(accounts: List<AccountSummary>) {
    if (accounts.isEmpty()) {
        Text(
            text = stringResource(R.string.settings_notifications_no_accounts),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 16.dp).testTag(PER_ACCOUNT_NOTIFICATIONS_TAG),
        )
        return
    }
    SectionHeading(
        R.string.settings_notifications_per_account,
        Modifier.testTag(PER_ACCOUNT_NOTIFICATIONS_TAG),
    )
    val context = LocalContext.current
    // TalkBack: "Ann, ann@example.org, double-tap to open notification sound and vibration".
    val openLabel = stringResource(R.string.settings_notifications_account_open)
    accounts.forEach { account ->
        // Keyed by account, so a row's press and ripple state follows its account when the list changes.
        key(account.id) {
            ListItem(
                headlineContent = {
                    Text(
                        accountName(account),
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        style = if (showsAddressApart(account)) ownDirection() else ltrDirection(),
                    )
                },
                // The address tells apart accounts with one name, and a name posing as another account (#1503).
                supportingContent =
                    if (showsAddressApart(account)) {
                        { Text(account.email, maxLines = 1, overflow = TextOverflow.Ellipsis, style = ltrDirection()) }
                    } else {
                        null
                    },
                // It opens the phone's settings for the account, as every row that opens a screen shows (#1283).
                trailingContent = { Chevron() },
                modifier =
                    Modifier
                        .heightIn(min = 48.dp)
                        .clickable(onClickLabel = openLabel) { openNotificationSettings(context, account) }
                        .testTag(accountNotificationsTag(account.id)),
            )
        }
    }
}

/** The header on Notifications above each account's row, or the no-account line in its place. */
internal const val PER_ACCOUNT_NOTIFICATIONS_TAG = "notifications-per-account"

/** The registry key of the per-account rows, so Search for "sound" or "vibration" lands on them (#1503). */
internal const val ACCOUNT_NOTIFICATIONS_KEY = "account_notifications"

/** The test tag of [account]'s row on Notifications. */
internal fun accountNotificationsTag(account: Long): String = "notifications-account-$account"
