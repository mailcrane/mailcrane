package app.mailcrane.ui.components

import androidx.activity.compose.LocalActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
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
 *
 * With [collapseEqual], an event equal to one still waiting isn't added again: twenty failed syncs while the screen
 * was away are one "No connection", not twenty in a row.
 */
class PendingEvents<T>(
    private val collapseEqual: Boolean = false,
) {
    private val nextId = AtomicLong()
    private val _items = MutableStateFlow<List<Pending<T>>>(emptyList())

    /** The events not acted on yet, oldest first. */
    val items: StateFlow<List<Pending<T>>> = _items.asStateFlow()

    /** Hands [value] to the screen, or to the next one if none is shown. Safe from any thread. */
    fun post(value: T) {
        val pending = Pending(nextId.getAndIncrement(), value)
        _items.update { items ->
            if (collapseEqual && items.any { it.value == value }) items else items + pending
        }
    }

    /** The event [id] has been acted on, so no screen gets it again. */
    fun shown(id: Long) = _items.update { items -> items.filterNot { it.id == id } }

    /** Forgets every waiting event [which] matches, as one that no longer applies. */
    fun drop(which: (T) -> Boolean) = _items.update { items -> items.filterNot { which(it.value) } }
}

/**
 * Acts on [events] one at a time, oldest first, while this is composed and its screen is started.
 *
 * At least once across a rotation: an event is marked shown only after [act] returns (for a snackbar, once it's
 * dismissed), so one cut short by the activity being recreated is acted on again by the next screen. Showing a notice
 * twice is better than losing it (#1149). One cut short because the screen was left for good (another screen opened
 * in its place) is dropped instead: shown again minutes later it would refer to nothing.
 *
 * An event that isn't safe twice (one that navigates or opens another app) is listed by [once]: it's marked shown
 * first, with no suspension before [act], so it runs exactly once. Nothing is taken while the screen is stopped: an
 * event taken after the activity saved its state could change navigation the next activity never sees, and so be lost.
 */
@Composable
fun <T> CollectPending(
    events: PendingEvents<T>,
    once: (T) -> Boolean = { false },
    act: suspend (T) -> Unit,
) {
    val currentOnce by rememberUpdatedState(once)
    val currentAct by rememberUpdatedState(act)
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val activity = LocalActivity.current
    // The event being acted on, if a screen leaving now would cut it short.
    val acting = remember(events) { arrayOfNulls<Long>(1) }
    LaunchedEffect(events, lifecycle) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                // Nothing is taken until this coroutine runs again: one cancelled while waiting leaves it held.
                val next = events.items.first { it.isNotEmpty() }.first()
                if (currentOnce(next.value)) {
                    events.shown(next.id)
                    currentAct(next.value)
                } else {
                    acting[0] = next.id
                    currentAct(next.value)
                    events.shown(next.id)
                    acting[0] = null
                }
            }
        }
    }
    DisposableEffect(events) {
        onDispose {
            val cut = acting[0]
            // Recreated (a rotation): the next screen shows it again. Left for good: it goes with the screen.
            if (cut != null && activity?.isChangingConfigurations != true) events.shown(cut)
        }
    }
}
