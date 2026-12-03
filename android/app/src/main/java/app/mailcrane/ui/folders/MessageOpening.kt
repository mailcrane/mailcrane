package app.mailcrane.ui.folders

import app.mailcrane.core.FolderRole
import app.mailcrane.core.FolderSummary
import app.mailcrane.ui.compose.DraftRequest

/** Where tapping a message leads (#1043): the message screen, or compose for a draft. */
sealed interface MessageOpening {
    /** Read it on the message screen. */
    data class Read(
        val messageId: Long,
    ) : MessageOpening

    /** Edit it in compose: it is a draft. */
    data class Edit(
        val request: DraftRequest,
    ) : MessageOpening
}

/**
 * Where opening [messageId] leads, tapped in [from] while [selected] is the folder shown (#1043). A draft opens in
 * compose whether tapped in a folder's list, search, a conversation or All inboxes: one in the Drafts folder, or
 * one [isDraft] says is a draft (its folder has the Drafts role, or it is flagged `\Draft` outside Trash, Spam
 * and All mail). A row of the Drafts folder's own list needs no lookup, so it still opens in compose if the lookup
 * fails. J/K, the next message after a move and a notification still open the message screen.
 */
suspend fun messageOpening(
    messageId: Long,
    from: OpenedFrom,
    selected: FolderSummary?,
    isDraft: suspend (Long) -> Boolean,
): MessageOpening {
    // All inboxes reads as an inbox, never as Drafts.
    val inDraftsList = from == OpenedFrom.LIST && selected?.role == FolderRole.DRAFTS
    return if (inDraftsList || isDraft(messageId)) {
        MessageOpening.Edit(DraftRequest(messageId = messageId))
    } else {
        MessageOpening.Read(messageId)
    }
}
