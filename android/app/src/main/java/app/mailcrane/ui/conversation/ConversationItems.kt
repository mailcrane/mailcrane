package app.mailcrane.ui.conversation

import app.mailcrane.core.MessageSummary

/** One line of a conversation (#1383): a message collapsed to a row, a message shown in full, or a fold. */
sealed interface ConversationItem {
    /** The lazy list's key: a message's id, or the fold's own. Unique within one conversation. */
    val key: Any

    /** A message collapsed to its row: a tap expands it. */
    data class Collapsed(
        val message: MessageSummary,
    ) : ConversationItem {
        override val key: Any get() = message.id
    }

    /** A message shown with its body: a tap on its header collapses it. */
    data class Expanded(
        val message: MessageSummary,
    ) : ConversationItem {
        override val key: Any get() = message.id
    }

    /** Collapsed messages in a row, [ids] in order, shown as one "N earlier messages" row. */
    data class Fold(
        val ids: List<Long>,
    ) : ConversationItem {
        val firstId: Long get() = ids.first()
        val count: Int get() = ids.size
        override val key: Any get() = "fold-$firstId"
    }
}

/**
 * The messages a conversation opens with expanded (#1383): the newest, which is the last in list order (never the
 * largest `Date:`, which a sender writes), and every unread one.
 */
fun initialExpanded(messages: List<MessageSummary>): Set<Long> =
    buildSet {
        messages.lastOrNull()?.let { add(it.id) }
        messages.forEach { if (!it.isSeen) add(it.id) }
    }

/** The fewest collapsed messages in a row that fold into one row (#1383). */
internal const val FOLD_MIN = 4

/**
 * What a conversation shows (#1383), in order. A message in [expanded] shows in full. The first message always
 * has a row of its own. After it, [FOLD_MIN] or more collapsed messages in a row fold into one [ConversationItem.Fold],
 * unless one of them is in [revealedFolds] (a fold the user opened, or a message they collapsed); shorter runs show
 * as collapsed rows.
 */
fun conversationItems(
    messages: List<MessageSummary>,
    expanded: Set<Long>,
    revealedFolds: Set<Long>,
): List<ConversationItem> {
    val items = ArrayList<ConversationItem>(messages.size)
    val run = ArrayList<MessageSummary>()

    fun endRun() {
        if (run.size >= FOLD_MIN && run.none { it.id in revealedFolds }) {
            items += ConversationItem.Fold(run.map { it.id })
        } else {
            run.forEach { items += ConversationItem.Collapsed(it) }
        }
        run.clear()
    }
    messages.forEachIndexed { index, message ->
        when {
            message.id in expanded -> {
                endRun()
                items += ConversationItem.Expanded(message)
            }
            index == 0 -> items += ConversationItem.Collapsed(message)
            else -> run += message
        }
    }
    endRun()
    return items
}
