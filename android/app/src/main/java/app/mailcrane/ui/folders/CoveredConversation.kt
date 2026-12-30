package app.mailcrane.ui.folders

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import app.mailcrane.ui.conversation.ConversationViewModel

/**
 * Stands in for an open conversation while a message covers it in one pane (#3234 self-review). A rotation from two
 * panes with a message open tears the conversation's cards down as kept, but doesn't put them up again: they are off
 * the screen, so they read again on Back (#1869), as cards a message covered without a rotation do. Their view models
 * outlive the cover, so what those had waiting (a file or link to open, a dialog) is dropped now, or it would open by
 * itself on Back (#3234 review). The conversation itself settles this only when it's composed, which here is not
 * before Back.
 */
@Composable
internal fun CoveredConversation(
    threadId: Long,
    originFolderId: Long?,
    /** The message that covers it. */
    openMessageId: Long,
    viewModel: ConversationViewModel =
        hiltViewModel<ConversationViewModel, ConversationViewModel.Factory>(
            // The key of ConversationScreen's own, so it's the same view model.
            key = if (originFolderId == null) "thread-$threadId" else "thread-$threadId-in-$originFolderId",
            creationCallback = { factory -> factory.create(threadId, originFolderId) },
        ),
) {
    LaunchedEffect(viewModel) { viewModel.rotationSettled(open = setOf(openMessageId)) }
}
