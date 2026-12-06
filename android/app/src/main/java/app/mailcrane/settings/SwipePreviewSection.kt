package app.mailcrane.settings

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import app.mailcrane.R
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.ui.messagelist.MessageRow
import app.mailcrane.ui.messagelist.SwipeableRow
import app.mailcrane.ui.messagelist.swipeA11yLabel
import app.mailcrane.ui.messagelist.swipeActions
import java.time.ZonedDateTime

/** The tag of Settings' sample row, for tests. */
internal const val SWIPE_PREVIEW_TAG = "swipe-preview"

/**
 * The sample row's time; null means now. Screenshot tests set it, so the golden doesn't change every minute
 * (#1282).
 */
internal val LocalSwipePreviewNow = staticCompositionLocalOf<ZonedDateTime?> { null }

/**
 * Settings' swipe section (#553): a made-up message row the user swipes to try each direction. A swipe runs
 * no mail action: the row springs back and the picker for that direction opens; picking saves the setting
 * and the sample shows it at once. A direction set to "none" can't be swiped, as in the list, so the two
 * choice rows below stay too, for that and for TalkBack and keyboards. Both open the same [ChoiceDialog].
 */
@Composable
internal fun SwipePreviewSection(swipe: SwipeSettings) {
    // Which direction's picker is open: true for right (start to end), false for left, null for none.
    var picking by rememberSaveable { mutableStateOf<Boolean?>(null) }
    val resources = LocalResources.current
    val locale = LocalConfiguration.current.locales[0]
    // Made once: a new date on every recomposition would format the row's date again each time.
    val fixed = LocalSwipePreviewNow.current
    val now = remember(fixed) { fixed ?: ZonedDateTime.now() }
    val sender = stringResource(R.string.swipe_preview_sender)
    val subject = stringResource(R.string.swipe_preview_subject)
    val sample = remember(sender, subject, now) { sampleMessage(sender, subject, now) }
    Column(Modifier.fillMaxWidth()) {
        Text(
            text = stringResource(R.string.swipe_preview_heading),
            style = MaterialTheme.typography.titleSmall,
            color = MaterialTheme.colorScheme.primary,
            modifier = Modifier.padding(start = 16.dp, end = 16.dp, top = 24.dp, bottom = 8.dp).semantics { heading() },
        )
        Text(
            text = stringResource(R.string.swipe_preview_hint),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
        )
        val right = swipe.right
        val left = swipe.left
        // The actions go on the sample's own node, the one TalkBack reads (#1459).
        val row: @Composable (List<CustomAccessibilityAction>) -> Unit = { actions ->
            MessageRow(
                message = sample,
                now = now,
                locale = locale,
                modifier = Modifier.testTag(SWIPE_PREVIEW_TAG).swipeActions(actions),
            )
        }
        // Until both swipes are read, the sample doesn't swipe: no action shows before the stored one (#921).
        if (right == null || left == null) {
            row(emptyList())
            return@Column
        }
        SwipeableRow(
            right = right,
            left = left,
            a11yLabel = { swipeA11yLabel(it, sample) },
            onSwipe = {},
            onSwipeToward = { startToEnd -> picking = startToEnd },
            directionLabel = { startToEnd ->
                val action = resources.getString(swipeLabel(if (startToEnd) right else left))
                val label = if (startToEnd) R.string.swipe_preview_right else R.string.swipe_preview_left
                resources.getString(label, action)
            },
            content = row,
        )
    }
    picking?.let { startToEnd ->
        // A picker restored after the process ended waits for the stored swipes, then shows again as the user left it.
        val current = (if (startToEnd) swipe.right else swipe.left) ?: return@let
        val title = stringResource(if (startToEnd) R.string.settings_swipe_right else R.string.settings_swipe_left)
        ChoiceDialog(
            title = title,
            options = swipeOptions(),
            selected = current,
            onSelect = {
                picking = null
                if (startToEnd) swipe.onRightChange(it) else swipe.onLeftChange(it)
            },
            onDismiss = { picking = null },
        )
    }
}

/** The swipe actions to choose from, in the order the list always showed them. */
@Composable
internal fun swipeOptions(): List<ChoiceOption<SwipeAction>> =
    SwipeAction.entries.map { ChoiceOption(it, stringResource(swipeLabel(it))) }

/** A made-up message for the sample row: an example.com sender, never real mail. */
private fun sampleMessage(
    sender: String,
    subject: String,
    now: ZonedDateTime,
) = MessageSummary(
    priority = Priority.NORMAL,
    id = -1,
    fromName = sender,
    fromAddr = "sample@example.com",
    subject = subject,
    snippet = "",
    date = now.toEpochSecond(),
    isSeen = true,
    isFlagged = false,
    hasAttachments = false,
)
