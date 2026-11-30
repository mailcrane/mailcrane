package app.mailcrane.ui.components

import android.os.SystemClock
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Snackbar
import androidx.compose.material3.SnackbarDefaults
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
import androidx.compose.material3.SnackbarVisuals
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import dagger.Module
import dagger.Provides
import dagger.hilt.InstallIn
import dagger.hilt.components.SingletonComponent
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/**
 * A monotonic clock in milliseconds for Undo windows: `SystemClock.elapsedRealtime()` on a device, never
 * wall time, which the user or the network can move. Tests pass their own.
 */
fun interface UndoClock {
    fun now(): Long
}

@Module
@InstallIn(SingletonComponent::class)
object UndoClockModule {
    @Provides
    fun provideUndoClock(): UndoClock = UndoClock { SystemClock.elapsedRealtime() }
}

/**
 * What is left at [now] of an Undo window of [windowMs] that opened at [offeredAt]; 0 when it has passed.
 * The timer runs from the action, never from when its snackbar gets on screen (#656). A clock behind
 * [offeredAt] (a saved deadline restored after a reboot) leaves nothing: the action may already be gone.
 */
fun undoTimeLeft(
    offeredAt: Long,
    now: Long,
    windowMs: Long,
): Long {
    val elapsed = now - offeredAt
    return if (elapsed < 0) 0 else (windowMs - elapsed).coerceIn(0, windowMs)
}

/** An Undo snackbar's text, carrying the [offer] it undoes, so [UndoSnackbarHost] can say which one was tapped. */
class UndoVisuals(
    override val message: String,
    override val actionLabel: String,
    val offer: Any,
) : SnackbarVisuals {
    override val withDismissAction: Boolean get() = false
    override val duration: SnackbarDuration get() = SnackbarDuration.Indefinite
}

/**
 * Shows [message] with an Undo action for [offer], for [timeLeftMs] at most; true if Undo was tapped. Nothing is
 * shown when no time is left.
 */
suspend fun SnackbarHostState.showUndo(
    message: String,
    actionLabel: String,
    timeLeftMs: Long,
    offer: Any,
): Boolean {
    if (timeLeftMs <= 0) return false
    val result = withTimeoutOrNull(timeLeftMs) { showSnackbar(UndoVisuals(message, actionLabel, offer)) }
    return result == SnackbarResult.ActionPerformed
}

/**
 * A [SnackbarHost] whose Undo action calls [onTapped] with the tapped offer at the click itself, before the
 * snackbar's coroutine hears of it (#1135). A rotation in the same frame cancels that coroutine after the tap, and
 * the tap would be lost, so [onTapped] must start the undo (once per offer: [followUndoOffers]' `onUndo` runs it
 * again when not cancelled). Other snackbars show as the default host shows them.
 */
@Composable
fun UndoSnackbarHost(
    state: SnackbarHostState,
    onTapped: (offer: Any) -> Unit,
    modifier: Modifier = Modifier,
) {
    val tapped by rememberUpdatedState(onTapped)
    SnackbarHost(state, modifier) { data ->
        val visuals = data.visuals
        if (visuals !is UndoVisuals) {
            Snackbar(data)
        } else {
            // As Snackbar(data) lays out its action, with the tap told first.
            Snackbar(
                modifier = Modifier.padding(12.dp),
                action = {
                    TextButton(
                        colors = ButtonDefaults.textButtonColors(contentColor = SnackbarDefaults.actionColor),
                        onClick = {
                            tapped(visuals.offer)
                            data.performAction()
                        },
                    ) { Text(visuals.actionLabel) }
                },
            ) { Text(visuals.message) }
        }
    }
}

/**
 * Shows the newest Undo [offers] holds, as most mail apps do: a newer offer replaces one still on screen
 * (whose action then just goes ahead), and each is shown only for [timeLeft] of its own window (#656).
 * [show] returns true if Undo was tapped; [onUndo] then undoes that offer's own action, unless the tap's click
 * already did ([UndoSnackbarHost]: [onUndo] must do nothing for an offer already undone, #1135). [onDone] runs
 * when an offer has been handled, Undo or not, replaced by a newer one included (so it must only clear
 * that very offer), but not when the screen left: an offer still in its window shows again for what is
 * left when the screen comes back.
 *
 * A newer offer [dismissShowing]s the Undo on screen rather than cancelling it, and waits for it to end:
 * an Undo tapped in the same frame has already resumed it with "action performed", which a dismissal
 * keeps, so the tap is never lost (#679 review). [dismissShowing] returns whether an Undo was on screen;
 * an offer not showing yet (waiting behind another snackbar) can't have been tapped, and is cancelled.
 */
suspend fun <T : Any> followUndoOffers(
    offers: Flow<T?>,
    timeLeft: (T) -> Long,
    show: suspend (offer: T, timeLeftMs: Long) -> Boolean,
    onUndo: (T) -> Unit,
    onDone: (T) -> Unit,
    dismissShowing: () -> Boolean,
) {
    coroutineScope {
        var current: Job? = null
        offers.collect { offer ->
            current?.let { previous ->
                if (previous.isActive && dismissShowing()) previous.join() else previous.cancelAndJoin()
            }
            current =
                offer?.let {
                    launch {
                        if (show(it, timeLeft(it))) onUndo(it)
                        onDone(it)
                    }
                }
        }
    }
}

/** For [followUndoOffers]: dismisses the Undo on screen, if any (the only snackbars here with an action). */
fun SnackbarHostState.dismissShownUndo(): Boolean {
    val shown = currentSnackbarData?.takeIf { it.visuals.actionLabel != null } ?: return false
    shown.dismiss()
    return true
}
