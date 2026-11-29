package app.mailcrane.ui.messagelist

import dagger.hilt.android.scopes.ActivityRetainedScoped
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.receiveAsFlow
import javax.inject.Inject

/**
 * What a closed conversation hands to the list (#815): its last Undo offer, and the notice for a swipe the core
 * refused after the screen had gone. State that outlives the conversation screen, so a swipe still in flight
 * when the user leaves still reaches the list when it completes. The list on screen takes it.
 */
@ActivityRetainedScoped
class UndoHandOff
    @Inject
    constructor() {
        private val _pending = MutableStateFlow<UndoOffer?>(null)

        /** The Undo offer handed over and not yet taken by a list. */
        val pending: StateFlow<UndoOffer?> = _pending.asStateFlow()

        private val _notices = Channel<Int>(Channel.BUFFERED)

        /** Notices (string resources) for swipes that completed after their conversation closed. */
        val notices: Flow<Int> = _notices.receiveAsFlow()

        /** Hands [offer] to the list; a newer one replaces it. */
        fun handToList(offer: UndoOffer) {
            _pending.value = offer
        }

        /** A list took [offer]; a newer one handed meanwhile stays. */
        fun taken(offer: UndoOffer) {
            _pending.compareAndSet(offer, null)
        }

        fun notice(message: Int) {
            _notices.trySend(message)
        }
    }
