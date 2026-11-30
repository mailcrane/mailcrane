package app.mailcrane.ui.compose

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import app.mailcrane.core.ComposeCore
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import javax.inject.Inject

/** What became of an Undo send. */
sealed interface UndoResult {
    /** The message was taken back and saved as draft [draftId]. */
    data class Draft(
        val draftId: Long,
    ) : UndoResult

    /** It had already started sending. */
    data object TooLate : UndoResult
}

/** Undo send: takes a waiting message back and saves it as a draft to reopen. */
@HiltViewModel
class UndoSendViewModel
    @Inject
    constructor(
        private val core: ComposeCore,
    ) : ViewModel() {
        // Held here, not called back: a result that comes after a rotation reaches the new screen, not the one
        // that asked (#1135). Not a channel either: one handed to the old screen's collector in the rotation's
        // frame would be dropped with it. A result stays until a screen has applied it ([resultShown]).
        private val _results = MutableStateFlow<List<UndoResult>>(emptyList())

        /** The results not yet applied, oldest first. */
        val results: StateFlow<List<UndoResult>> = _results.asStateFlow()

        /** The oldest of [results] has been applied. */
        fun resultShown() = _results.update { it.drop(1) }

        // Main thread only. The tap's click and the snackbar's coroutine both ask; only the first runs (#1135).
        private val undone = mutableSetOf<Long>()

        /** Takes back the message waiting as [outboxId], once however often it's asked; the result joins [results]. */
        fun undo(outboxId: Long) {
            if (!undone.add(outboxId)) return
            viewModelScope.launch {
                val draftId =
                    try {
                        core.cancelPending(outboxId)?.let { core.saveDraft(null, it) }
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        null
                    }
                val result = if (draftId != null) UndoResult.Draft(draftId) else UndoResult.TooLate
                _results.update { it + result }
            }
        }
    }
