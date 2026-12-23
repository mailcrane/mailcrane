package app.mailcrane.ui.message

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.DisplayNameWarning
import app.mailcrane.ui.text.isolate
import app.mailcrane.ui.text.ltrIsolate

/**
 * Warns above the body when the From name, or the From address itself before its last @ (#2672), shows
 * an address or domain from another organisation than the real sender (M5-07). The core decides; this only shows its two strings.
 */
@Composable
internal fun DisplayNameBanner(warning: DisplayNameWarning?) {
    if (warning == null) return
    Surface(
        color = MaterialTheme.colorScheme.errorContainer,
        contentColor = MaterialTheme.colorScheme.onErrorContainer,
        shape = MaterialTheme.shapes.medium,
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 16.dp, vertical = 8.dp)
                .testTag("display-name-banner")
                .semantics(mergeDescendants = true) {},
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier.padding(16.dp),
        ) {
            Icon(
                painter = painterResource(R.drawable.ic_mc_error),
                contentDescription = null,
                modifier = Modifier.size(20.dp),
            )
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(
                    text = stringResource(R.string.message_display_name_title),
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.Bold,
                )
                Text(
                    text =
                        stringResource(
                            // The claim may be in the address itself, before its last @ (#2672 review).
                            if (warning.inAddress) {
                                R.string.message_address_claim_warning
                            } else {
                                R.string.message_display_name_warning
                            },
                            isolate(warning.claimed),
                            ltrIsolate(warning.actual),
                        ),
                    style = MaterialTheme.typography.bodyMedium,
                )
            }
        }
    }
}
