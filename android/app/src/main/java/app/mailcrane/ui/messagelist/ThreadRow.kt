package app.mailcrane.ui.messagelist

import androidx.compose.foundation.clickable
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.core.ThreadSummary
import java.time.ZonedDateTime
import java.util.Locale

/** The row a conversation shows as: like a message, naming its people, with the message count (M4-02). */
internal fun threadAsSummary(
    thread: ThreadSummary,
    newest: MessageSummary?,
): MessageSummary =
    MessageSummary(
        priority = newest?.priority ?: Priority.NORMAL,
        id = thread.newestMessageId,
        fromName = thread.participants.joinToString(", "),
        fromAddr = newest?.fromAddr.orEmpty(),
        subject = thread.subject,
        snippet = newest?.snippet.orEmpty(),
        date = thread.lastDate,
        isSeen = thread.unreadCount == 0u,
        isFlagged = thread.isFlagged,
        hasAttachments = thread.hasAttachments,
        // Its messages' colour flags here, each once (#262).
        colourFlags = thread.colourFlags,
    )

@Composable
internal fun ThreadRow(
    thread: ThreadSummary,
    newest: MessageSummary?,
    now: ZonedDateTime,
    locale: Locale,
    /** Extra behaviour, such as the list's selection actions for TalkBack (#554). */
    modifier: Modifier = Modifier,
    selecting: Boolean = false,
    selected: Boolean = false,
    onAvatarClick: (() -> Unit)? = null,
    /** Its message is the one open in the other pane (#1450); the caller decides, see [isCurrentThread]. */
    current: Boolean = false,
    onClick: () -> Unit,
) {
    MessageRow(
        message = threadAsSummary(thread, newest),
        now = now,
        locale = locale,
        modifier =
            modifier
                .clickable(onClick = onClick)
                .testTag("thread-row"),
        selecting = selecting,
        selected = selected,
        onAvatarClick = onAvatarClick,
        // The picture shows the newest sender, not every participant.
        avatarName = newest?.fromName ?: thread.participants.firstOrNull().orEmpty(),
        // Under the date, inside the row, so it takes no width from the first line (#392).
        count = thread.messageCount.toInt(),
        current = current,
    )
}

/**
 * Whether [thread] is the one whose message [openMessageId] is open in the other pane (#1450). Only a thread of one
 * can tell: [ThreadSummary] carries its newest message's id, not its members', so a longer thread is never marked
 * (a non-goal of #1450).
 */
internal fun isCurrentThread(
    thread: ThreadSummary,
    openMessageId: Long?,
): Boolean = openMessageId != null && thread.messageCount == 1u && thread.newestMessageId == openMessageId
