package app.mailcrane.ui.messagelist

import androidx.compose.foundation.clickable
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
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
 * Whether [thread] holds a message of [openMessageIds], open in the other pane (#1450): its newest one, known at
 * once, or any other, by the conversation [openThreadIds] says it is in (#2336). [ThreadSummary] carries only its
 * newest message's id, so an older one is found by the core's lookup, [rememberOpenThreadIds].
 */
internal fun isCurrentThread(
    thread: ThreadSummary,
    openMessageIds: Set<Long>,
    openThreadIds: Set<Long> = emptySet(),
): Boolean = thread.newestMessageId in openMessageIds || thread.threadId in openThreadIds

/** A lookup's answer, with the open messages it was asked for. */
private class OpenThreads(
    val forIds: Set<Long>,
    val threadIds: Set<Long>,
)

/**
 * The conversations the open messages are in (#2336), read from the core off the main thread by [lookup]. Only open
 * messages this folder lists ([listed]) are looked up, so a message opened from search or followed to another folder
 * never marks this folder's row of its conversation. Empty outside the threads view, and until the answer for exactly
 * these messages arrives, so a lookup that finishes after J or K opened another message never marks the old row.
 * Read again when they change (the old read is cancelled) or the list's set of conversations does, so the mark
 * follows a merge and a row's page loading; a sync that only updates rows doesn't restart it.
 */
@Composable
internal fun rememberOpenThreadIds(
    showThreads: Boolean,
    openMessageIds: Set<Long>,
    listed: Map<Long, MessageSummary>,
    threads: List<ThreadSummary>,
    lookup: suspend (List<Long>) -> Set<Long>,
): Set<Long> {
    val read by rememberUpdatedState(lookup)
    val asked = remember(openMessageIds, listed) { openMessageIds.filterTo(mutableSetOf()) { it in listed } }
    val threadIds = remember(threads) { threads.mapTo(mutableSetOf()) { it.threadId } }
    var answer by remember { mutableStateOf<OpenThreads?>(null) }
    LaunchedEffect(showThreads, asked, threadIds) {
        if (!showThreads || asked.isEmpty()) return@LaunchedEffect
        answer = OpenThreads(asked, read(asked.toList()))
    }
    return answer?.takeIf { showThreads && asked.isNotEmpty() && it.forIds == asked }?.threadIds.orEmpty()
}
