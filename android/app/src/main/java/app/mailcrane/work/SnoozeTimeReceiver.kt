package app.mailcrane.work

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import dagger.hilt.EntryPoint
import dagger.hilt.InstallIn
import dagger.hilt.android.EntryPointAccessors
import dagger.hilt.components.SingletonComponent
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/** The broadcasts after which the background snooze wake is set again (#1426). */
internal val SNOOZE_TIME_ACTIONS = setOf(Intent.ACTION_TIME_CHANGED, Intent.ACTION_TIMEZONE_CHANGED)

/**
 * Sets the background snooze wake again after the clock or time zone changes (#1426): [SnoozeWorker]'s
 * delay was worked out from the old clock, so a wake time could otherwise pass with nothing running.
 */
class SnoozeTimeReceiver : BroadcastReceiver() {
    @EntryPoint
    @InstallIn(SingletonComponent::class)
    interface Deps {
        fun snoozeWaker(): SnoozeWaker
    }

    override fun onReceive(
        context: Context,
        intent: Intent,
    ) {
        if (intent.action !in SNOOZE_TIME_ACTIONS) return
        val waker = EntryPointAccessors.fromApplication(context.applicationContext, Deps::class.java).snoozeWaker()
        val pending = goAsync()
        CoroutineScope(Dispatchers.IO).launch {
            try {
                // Well inside the 10 seconds a receiver gets. It can fire: the reschedule only suspends (the gate's
                // lock, the database read), with no blocking wait (#1874 review).
                withTimeoutOrNull(RESCHEDULE_TIMEOUT_MS) { waker.reschedule() }
            } finally {
                pending.finish()
            }
        }
    }
}

private const val RESCHEDULE_TIMEOUT_MS = 8_000L
