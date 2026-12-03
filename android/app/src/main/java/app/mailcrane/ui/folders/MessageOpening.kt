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
 * compose whether tapped in a folder's list, search, a conversation or All inboxes: a row of the Drafts folder's
 * own list, or the draft [draftToEdit] names for it (the message itself in a Drafts folder, or the account's
 * Drafts copy of a message flagged `\Draft` elsewhere, such as Gmail's Starred or label copy). Compose edits only
 * a Drafts copy, so sending or discarding never expunges a copy from another folder (#1245 review). A row of the
 * Drafts folder's own list needs no lookup, so it still opens in compose if the lookup fails. J/K, the next
 * message after a move and a notification still open the message screen.
 */
suspend fun messageOpening(
    messageId: Long,
    from: OpenedFrom,
    selected: FolderSummary?,
    draftToEdit: suspend (Long) -> Long?,
): MessageOpening {
    // All inboxes reads as an inbox, never as Drafts.
    val inDraftsList = from == OpenedFrom.LIST && selected?.role == FolderRole.DRAFTS
    val draft = if (inDraftsList) messageId else draftToEdit(messageId)
    return if (draft != null) {
        MessageOpening.Edit(DraftRequest(messageId = draft))
    } else {
        MessageOpening.Read(messageId)
    }
}
