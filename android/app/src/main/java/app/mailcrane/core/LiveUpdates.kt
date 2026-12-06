package app.mailcrane.core

import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/**
 * Starts and stops the core's live updates (IMAP IDLE, or polling) for each account. An interface
 * so [LiveUpdatesObserver] can be tested with a fake. The calls block: run them off the main
 * thread.
 */
interface LiveUpdatesEngine {
    /** Every account's id, or, when they can't be read, the ones read last (#792). */
    fun accountIds(): List<Long>

    /** Starts live updates for [accountId]; returns whether they are running. */
    fun start(accountId: Long): Boolean

    /** Stops live updates for [accountId], within about 2 seconds. */
    fun stop(accountId: Long)
}

/**
 * The saved accounts changed: one was added or removed (#1422). An interface so view
 * models can be tested with a fake.
 */
fun interface AccountsChanged {
    /** Re-reads the accounts and starts or stops live updates to match. Returns at once. */
    fun accountsChanged()
}

/**
 * Moves an account to new servers through the engine that runs its syncs and live updates (#1460), so the save
 * waits for a running sync and its connections move with it. An interface so view models can be tested with a fake.
 */
fun interface AccountServers {
    /**
     * Moves password account [accountId] to [incoming] and [outgoing] once both log in, as setup checks them. A
     * host change needs [password] typed again: the saved one only ever goes to the servers it was saved for. With
     * only a port or security change, null checks with the saved one. A typed password replaces the saved one once
     * saved. A refusal changes nothing; on success the account's live updates, if they were on, start again on the
     * new servers. @throws AddAccountException
     */
    suspend fun updateServers(
        accountId: Long,
        incoming: ServerConfig,
        outgoing: ServerConfig,
        password: String?,
    )
}

/**
 * Removes an account through the engine that runs its live updates (#1452), so they stop and its
 * connections close with it. An interface so view models can be tested with a fake.
 */
fun interface AccountRemoval {
    /** Removes account [accountId] and all its mail from this device. @throws RemoveAccountFailure */
    suspend fun remove(accountId: Long)
}

/**
 * Keeps live updates running while the app is in the foreground. Register it with
 * `ProcessLifecycleOwner`: it starts every account's live updates on `ON_START` and stops them on
 * `ON_STOP`. New mail then appears within seconds while the app is open, and nothing runs in the
 * background (that is M4-05, push notifications). An account added or removed while it runs is picked
 * up through [accountsChanged] (#1422).
 */
class LiveUpdatesObserver(
    private val engine: LiveUpdatesEngine,
    private val scope: CoroutineScope,
    dispatcher: CoroutineDispatcher,
    /** True while something else (always-on sync, M4-05) needs them kept on in the background. */
    private val keepInBackground: () -> Boolean = { false },
) : DefaultLifecycleObserver,
    AccountsChanged {
    // One call at a time, in order, so a quick background-foreground switch never stops updates
    // after they were started again.
    private val serial = dispatcher.limitedParallelism(1)

    // Only touched on [serial].
    private val running = mutableSetOf<Long>()

    // Whether the app is in the foreground, as the last lifecycle call said. Only touched on [serial].
    private var foreground = false

    override fun onStart(owner: LifecycleOwner) = onForeground()

    override fun onStop(owner: LifecycleOwner) = onBackground()

    /** The app came to the foreground: start live updates for every account. */
    fun onForeground() {
        scope.launch(serial) {
            foreground = true
            val ids = engine.accountIds()
            // A removed account's id doesn't linger (#1452): the engine already stopped it.
            running.retainAll(ids.toSet())
            for (id in ids) {
                if (engine.start(id)) running += id
            }
        }
    }

    /** The app went to the background: stop every live update that was started. */
    fun onBackground() {
        scope.launch(serial) {
            foreground = false
            if (keepInBackground()) return@launch
            for (id in running) engine.stop(id)
            running.clear()
        }
    }

    /**
     * An account was added or removed (#1422): start live updates for each new one, while
     * in the foreground or kept on in the background, and stop each one no longer listed. In call order
     * with the lifecycle calls.
     */
    override fun accountsChanged() {
        scope.launch(serial) {
            // A failed read hands back the list read before (#792), so it stops nothing.
            val ids = engine.accountIds()
            val gone = running - ids.toSet()
            for (id in gone) engine.stop(id)
            running -= gone
            if (!foreground && !keepInBackground()) return@launch
            for (id in ids) {
                if (id !in running && engine.start(id)) running += id
            }
        }
    }
}
