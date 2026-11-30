package app.mailcrane.ui.components

import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flow

/**
 * The events as a screen takes them, oldest first, each marked shown as it's read: the view model tests' stand-in for
 * [CollectPending] (#1149).
 */
fun <T> PendingEvents<T>.taken(): Flow<T> =
    flow {
        while (true) {
            val next = items.first { it.isNotEmpty() }.first()
            shown(next.id)
            emit(next.value)
        }
    }

/** The oldest event, waiting for one if there's none yet, marked shown. */
suspend fun <T> PendingEvents<T>.first(): T = taken().first()
