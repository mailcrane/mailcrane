package app.mailcrane.ui.components

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import java.util.concurrent.atomic.AtomicLong

/** One event waiting for a screen, with an id that tells it from an equal one posted again. */
data class Pending<T>(
    val id: Long,
    val value: T,
)

/**
 * One-off events from a view model to its screen (a notice, an effect), held as state until a screen has acted on
 * them (#1149). A `Channel` read with `receiveAsFlow()` loses the event a screen's collector takes in the frame it's
 * torn down, as a rotation does; held here, the next screen gets it instead. Read with [CollectPending].
 */
class PendingEvents<T> {
    private val nextId = AtomicLong()
    private val _items = MutableStateFlow<List<Pending<T>>>(emptyList())

    /** The events not acted on yet, oldest first. */
    val items: StateFlow<List<Pending<T>>> = _items.asStateFlow()

    /** Hands [value] to the screen, or to the next one if none is shown. Safe from any thread. */
    fun post(value: T) {
        val pending = Pending(nextId.getAndIncrement(), value)
        _items.update { it + pending }
    }

    /** The event [id] has been acted on, so no screen gets it again. */
    fun shown(id: Long) = _items.update { items -> items.filterNot { it.id == id } }
}

/**
 * Acts on [events] one at a time, oldest first, for as long as this is composed.
 *
 * At least once by default: an event is marked shown only after [act] returns (for a snackbar, once it's dismissed),
 * so one whose screen is torn down part way, as by a rotation, is acted on again by the next screen. Showing a notice
 * twice is better than losing it (#1149). An event that isn't safe twice (one that navigates or opens another app)
 * is listed by [once]: it's marked shown first, with no suspension before [act], so it runs exactly once, as long as
 * [act] doesn't suspend for it.
 */
@Composable
fun <T> CollectPending(
    events: PendingEvents<T>,
    once: (T) -> Boolean = { false },
    act: suspend (T) -> Unit,
) {
    val currentOnce by rememberUpdatedState(once)
    val currentAct by rememberUpdatedState(act)
    LaunchedEffect(events) {
        while (true) {
            // Nothing is taken until this coroutine runs again: one cancelled while waiting leaves the event held.
            val next = events.items.first { it.isNotEmpty() }.first()
            if (currentOnce(next.value)) {
                events.shown(next.id)
                currentAct(next.value)
            } else {
                currentAct(next.value)
                events.shown(next.id)
            }
        }
    }
}
