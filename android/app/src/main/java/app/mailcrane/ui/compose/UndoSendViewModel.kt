package app.mailcrane.ui.compose

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.core.ComposeCore
import app.mailcrane.core.InviteCore
import app.mailcrane.core.InviteUndoOutcome
import app.mailcrane.core.UndoSendOutcome
import app.mailcrane.ui.components.RecentKeys
import app.mailcrane.ui.message.InviteReplies
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import javax.inject.Inject

/** What became of an Undo send asked for on [accountId]'s screen. */
sealed interface UndoResult {
    val accountId: Long

    /** The message was taken back and saved as draft [draftId]. */
    data class Draft(
        override val accountId: Long,
        val draftId: Long,
    ) : UndoResult

    /** It had already started sending. */
    data class TooLate(
        override val accountId: Long,
    ) : UndoResult

    /** Taking it back failed, so nothing changed: it's still in the outbox and will be sent (#1151). */
    data class Failed(
        override val accountId: Long,
    ) : UndoResult

    /** A calendar invite's answer (#263): [outcome] says whether it was taken back. */
    data class Invite(
        override val accountId: Long,
        val outcome: InviteUndoOutcome,
    ) : UndoResult
}

/**
 * Undo send: takes a waiting message back and saves it as a draft to reopen, or takes a calendar invite's answer
 * back out of the outbox (#263).
 */
@HiltViewModel
class UndoSendViewModel
    @Inject
    constructor(
        private val core: ComposeCore,
        private val invites: InviteCore? = null,
        private val inviteReplies: InviteReplies? = null,
    ) : ViewModel() {
        // Held here, not called back: a result that comes after a rotation reaches the new screen, not the one
        // that asked (#1135). Not a channel either: one handed to the old screen's collector in the rotation's
        // frame would be dropped with it. A result stays until a screen has applied it ([resultShown]).
        private val _results = MutableStateFlow<List<UndoResult>>(emptyList())

        /** The results not yet applied, oldest first. */
        val results: StateFlow<List<UndoResult>> = _results.asStateFlow()

        /** The oldest of [results] has been applied. */
        fun resultShown() = _results.update { it.drop(1) }

        // The tap's click and the snackbar's coroutine both ask; only the first runs (#1135).
        private val undone = RecentKeys<Long>()

        /**
         * Takes back the message waiting as [outboxId], sent from [accountId], once however often it's asked. The
         * result joins [results] tagged with the account, since every account's screen shares this view model.
         */
        fun undo(
            outboxId: Long,
            accountId: Long,
            inviteMessageId: Long? = null,
        ) {
            if (!undone.add(outboxId)) return
            if (inviteMessageId != null) return undoInvite(outboxId, accountId, inviteMessageId)
            viewModelScope.launch {
                // One core call: the outbox row and the draft change together or not at all (#1151).
                val result =
                    try {
                        when (val outcome = core.undoSend(outboxId)) {
                            is UndoSendOutcome.Draft -> UndoResult.Draft(accountId, outcome.draftId)
                            UndoSendOutcome.TooLate -> UndoResult.TooLate(accountId)
                        }
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        // Nothing changed and the message will be sent. The key stays taken: the snackbar's own
                        // second ask (#1135) mustn't run a second undo, and tapping Undo has dismissed it, so
                        // there's no retry to allow (#1168 review).
                        UndoResult.Failed(accountId)
                    }
                _results.update { it + result }
            }
        }

        /** [undo] for message [messageId]'s invite answer, waiting as [outboxId]: no draft, the card's buttons return. */
        private fun undoInvite(
            outboxId: Long,
            accountId: Long,
            messageId: Long,
        ) {
            val core = invites ?: return
            viewModelScope.launch {
                // Not cancellable: once the core takes the reply back, the card must hear of it (#2039 self-review).
                withContext(NonCancellable) {
                    val outcome =
                        try {
                            core.undo(outboxId)
                        } catch (_: Exception) {
                            // Never crash (AGENTS.md §3): nothing changed, so the answer is still on its way.
                            InviteUndoOutcome.FAILED
                        }
                    if (outcome == InviteUndoOutcome.UNDONE) inviteReplies?.undone(messageId)
                    _results.update { it + UndoResult.Invite(accountId, outcome) }
                }
            }
        }
    }
