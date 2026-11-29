package app.mailcrane.ui.messagelist

import dagger.hilt.android.scopes.ActivityRetainedScoped
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import javax.inject.Inject

/** An Undo offer handed to the list, with the account of its message (#839). */
data class HandedUndo(
    val offer: UndoOffer,
    val accountId: Long,
)

/** A notice handed to the list (a string resource), with its account and when it was made (#839). */
data class HandedNotice(
    val message: Int,
    val accountId: Long,
    val at: Long,
)

/**
 * What a closed conversation hands to the list (#815): its last Undo offer, and the notice for a swipe the core
 * refused after the screen had gone. State that outlives the conversation screen, so a swipe still in flight
 * when the user leaves still reaches the list when it completes. The list on screen takes what belongs to its
 * account (All inboxes takes any), and a notice only while it is fresh (#839).
 */
@ActivityRetainedScoped
class UndoHandOff
    @Inject
    constructor() {
        private val _pending = MutableStateFlow<HandedUndo?>(null)

        /** The Undo offer handed over and not yet taken by a list. */
        val pending: StateFlow<HandedUndo?> = _pending.asStateFlow()

        private val _notice = MutableStateFlow<HandedNotice?>(null)

        /** The newest notice for a swipe that completed after its conversation closed. */
        val notice: StateFlow<HandedNotice?> = _notice.asStateFlow()

        /** Hands [offer], for a message of [accountId], to the list; a newer one replaces it. */
        fun handToList(
            offer: UndoOffer,
            accountId: Long,
        ) {
            _pending.value = HandedUndo(offer, accountId)
        }

        /** A list took [handed]; a newer one handed meanwhile stays. */
        fun taken(handed: HandedUndo) {
            _pending.compareAndSet(handed, null)
        }

        /** Hands the list [message] about a message of [accountId], made at [at] on the Undo clock. */
        fun notice(
            message: Int,
            accountId: Long,
            at: Long,
        ) {
            _notice.value = HandedNotice(message, accountId, at)
        }

        /** A list showed (or dropped as stale) [notice]. */
        fun noticeTaken(notice: HandedNotice) {
            _notice.compareAndSet(notice, null)
        }
    }
