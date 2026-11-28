package app.mailcrane.ui.components

import android.os.SystemClock
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
import dagger.Module
import dagger.Provides
import dagger.hilt.InstallIn
import dagger.hilt.components.SingletonComponent
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.collectLatest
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

/**
 * Shows [message] with an Undo action for [timeLeftMs] at most; true if Undo was tapped. Nothing is shown
 * when no time is left.
 */
suspend fun SnackbarHostState.showUndo(
    message: String,
    actionLabel: String,
    timeLeftMs: Long,
): Boolean {
    if (timeLeftMs <= 0) return false
    val result =
        withTimeoutOrNull(timeLeftMs) {
            showSnackbar(message = message, actionLabel = actionLabel, duration = SnackbarDuration.Indefinite)
        }
    return result == SnackbarResult.ActionPerformed
}

/**
 * Shows the newest Undo [offers] holds, as most mail apps do: a newer offer replaces one still on screen
 * (whose action then just goes ahead), and each is shown only for [timeLeft] of its own window (#656).
 * [show] returns true if Undo was tapped; [onUndo] then undoes that offer's own action. [onDone] runs
 * when an offer has been handled, Undo or not, but not when a newer one replaced it or the screen left:
 * an offer still in its window shows again for what is left when the screen comes back.
 */
suspend fun <T : Any> followUndoOffers(
    offers: Flow<T?>,
    timeLeft: (T) -> Long,
    show: suspend (offer: T, timeLeftMs: Long) -> Boolean,
    onUndo: (T) -> Unit,
    onDone: (T) -> Unit,
) {
    offers.collectLatest { offer ->
        if (offer == null) return@collectLatest
        if (show(offer, timeLeft(offer))) onUndo(offer)
        onDone(offer)
    }
}
