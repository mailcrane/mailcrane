package app.mailcrane.ui.messagelist

import androidx.compose.foundation.clickable
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import app.mailcrane.core.MessageSummary
import app.mailcrane.core.Priority
import app.mailcrane.core.ThreadSummary
import app.mailcrane.ui.text.visibleName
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
        // A participant with nothing visible in their name is left out, rather than showing as an empty slot between
        // commas; with none left, the row shows the newest sender's address (#2288).
        fromName =
            thread.participants
                .map(::visibleName)
                .filter { it.isNotEmpty() }
                .joinToString(", "),
        fromAddr = newest?.fromAddr.orEmpty(),
        subject = thread.subject,
        snippet = newest?.snippet.orEmpty(),
        date = thread.lastDate,
        isSeen = thread.unreadCount == 0u,
        isFlagged = thread.isFlagged,
        hasAttachments = thread.hasAttachments,
        // Its messages' colour flags here, each once (#262).
        colourFlags = thread.colourFlags,
        // A placeholder (#3214) is never threaded, so it is a row of its own: it shows as one.
        unreadable = thread.messageCount == 1u && newest?.unreadable == true,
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
 * Whether [thread] holds a message of [openMessageIds], open in the other pane (#1450). Only a thread of one can
 * tell: [ThreadSummary] carries its newest message's id, not its members', so a longer thread is never marked (a
 * non-goal of #1450).
 */
internal fun isCurrentThread(
    thread: ThreadSummary,
    openMessageIds: Set<Long>,
): Boolean = thread.messageCount <= 1u && thread.newestMessageId in openMessageIds
