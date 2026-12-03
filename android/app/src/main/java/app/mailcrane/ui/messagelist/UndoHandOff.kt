package app.mailcrane.ui.messagelist

import app.mailcrane.core.UNDO_WINDOW_MS
import app.mailcrane.ui.components.RecentKeys
import app.mailcrane.ui.components.UndoClock
import app.mailcrane.ui.components.undoTimeLeft
import dagger.hilt.android.scopes.ActivityRetainedScoped
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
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

        /**
         * A screen takes [handed]; a newer one handed meanwhile stays. False when another screen took it first, so
         * an offer shows on one screen only (#1369).
         */
        fun taken(handed: HandedUndo): Boolean = _pending.compareAndSet(handed, null)

        /** Hands the list [message] about a message of [accountId], made at [at] on the Undo clock. */
        fun notice(
            message: Int,
            accountId: Long,
            at: Long,
        ) {
            _notice.value = HandedNotice(message, accountId, at)
        }

        /** A screen shows (or drops as stale) [notice]; false when another screen took it first. */
        fun noticeTaken(notice: HandedNotice): Boolean = _notice.compareAndSet(notice, null)
    }

/**
 * Whether a screen takes what was handed for [accountId]: its own account's ([screenAccount]), or any when it
 * covers every account (All inboxes, a search of them) or isn't tied to one yet (#839, #1369).
 */
fun takesHandedFor(
    accountId: Long,
    screenAccount: Long?,
    everyAccount: Boolean,
): Boolean = everyAccount || screenAccount == null || accountId == screenAccount

/**
 * The newest Undo on offer on a screen that also takes the offers [handOff] holds (#1369): the list and search
 * share it, so the Undo for a message archived or deleted in the reader opened over either comes back to it.
 * Only the newest shows: a newer offer replaces an older one, whose action then goes ahead (#656). [undo] runs
 * the Undo, once per offer ([undoOnce]). Main thread only.
 */
class HandedUndoOffers(
    private val handOff: UndoHandOff,
    private val clock: UndoClock,
    private val undo: (ListUndoOffer) -> Unit,
) {
    private val _offer = MutableStateFlow<ListUndoOffer?>(null)

    /** The Undo on offer, shown for what is left of [UNDO_WINDOW_MS] from its own `offeredAt` ([timeLeft]). */
    val offer: StateFlow<ListUndoOffer?> = _offer.asStateFlow()

    /** The Undo offer handed over and not yet taken by any screen. */
    val handed: StateFlow<HandedUndo?> get() = handOff.pending

    /** The newest notice for a swipe that completed after its screen had gone. */
    val notices: StateFlow<HandedNotice?> get() = handOff.notice

    /** What is left of [offer]'s Undo window now, on the monotonic clock; 0 when it has passed. */
    fun timeLeft(offer: ListUndoOffer): Long = undoTimeLeft(offer.offeredAt, clock.now(), UNDO_WINDOW_MS)

    /** The screen's own new offer, after its own action: it replaces the one on offer. */
    fun offer(offer: ListUndoOffer) {
        _offer.value = offer
    }

    /** An offer made elsewhere (a conversation that closed, #571), unless a newer one is on offer. */
    fun take(offer: ListUndoOffer) {
        _offer.update { current -> if (current == null || current.offeredAt <= offer.offeredAt) offer else current }
    }

    /** Takes [handed] if no other screen took it first; true when it did. */
    fun takeHanded(handed: HandedUndo): Boolean {
        if (!handOff.taken(handed)) return false
        take(handed.offer)
        lastHanded = handed
        return true
    }

    // The last offer taken from the hand-off, with its account, for [handBack].
    private var lastHanded: HandedUndo? = null

    /**
     * The screen really closed (#1369 review): a handed offer still on show goes on to the list, for its time
     * left, as a closed conversation's does (#815), and isn't shown here again.
     */
    fun handBack() {
        val handed = lastHanded ?: return
        lastHanded = null
        if (_offer.value != handed.offer) return
        if (timeLeft(handed.offer) > 0) handOff.handToList(handed.offer, handed.accountId)
        done(handed.offer)
    }

    /** Takes a handed notice; true when this screen took it and it is still fresh enough to show (#839). */
    fun takeNotice(notice: HandedNotice): Boolean =
        handOff.noticeTaken(notice) && clock.now() - notice.at < UNDO_WINDOW_MS

    /** The screen is done with [offer]; a newer offer made meanwhile stays. */
    fun done(offer: ListUndoOffer) {
        _offer.compareAndSet(offer, null)
    }

    // Offers already undone, by an Undo's click or its snackbar's coroutine (#1135).
    private val undone = RecentKeys<ListUndoOffer>()

    /**
     * The snackbar's Undo for [offer], run once however often it's asked: the tap's click asks first, so a
     * rotation in the same frame can't lose it, and the snackbar's coroutine asks again when not cancelled
     * (#1135). [offer] is no longer offered, so the screen after a rotation doesn't show it again.
     */
    fun undoOnce(offer: ListUndoOffer) {
        if (!undone.add(offer)) return
        done(offer)
        undo(offer)
    }
}
