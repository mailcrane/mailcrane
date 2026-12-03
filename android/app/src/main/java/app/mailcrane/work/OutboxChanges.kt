package app.mailcrane.work

import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.asSharedFlow
import javax.inject.Qualifier

/**
 * "Account N's outbox may have changed" (#1358): every send attempt, by [OutboxSender] or [OutboxWorker],
 * and every Sent-copy save by the sender loop. The open Outbox and the drawer's Outbox count re-read the
 * queue on it, so a sent row leaves the screen and a failed try shows without reopening it.
 *
 * One object for the process, as the senders reach it from [OutboxSender]'s companion. No replay: with
 * nobody listening a change is dropped, and the next screen open reads the queue anyway. A dropped value
 * in a burst is harmless too, since any later one re-reads the whole list.
 */
object OutboxChanges {
    private val changes =
        MutableSharedFlow<Long>(extraBufferCapacity = 64, onBufferOverflow = BufferOverflow.DROP_OLDEST)

    /** The account ids whose outbox may have changed. */
    val flow: SharedFlow<Long> = changes.asSharedFlow()

    fun changed(accountId: Long) {
        changes.tryEmit(accountId)
    }
}

/** Marks the injected [OutboxChanges.flow], so screens and tests can supply their own. */
@Qualifier
@Retention(AnnotationRetention.BINARY)
annotation class OutboxChangeFlow
