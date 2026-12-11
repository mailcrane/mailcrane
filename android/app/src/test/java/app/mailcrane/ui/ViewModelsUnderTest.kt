package app.mailcrane.ui

import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.ViewModelStore
import androidx.lifecycle.viewModelScope
import androidx.lifecycle.viewmodel.viewModelFactory
import kotlinx.coroutines.Job
import kotlinx.coroutines.job
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.reflect.KClass

/**
 * Keeps the view models a test makes, so `@After` can clear them and wait for their work to end before
 * `Dispatchers.resetMain()` (#2003). Work still running then, such as a hop to `Dispatchers.IO`, comes back to a
 * Main that is gone and fails whichever test runs next with `UncaughtExceptionsBeforeTest`.
 *
 * The wait relies on Main being an `UnconfinedTestDispatcher`, as the tests set it: a cancelled coroutine then
 * finishes as soon as it is cancelled, with no scheduler left to advance once `runTest` has returned. Threads a
 * view model starts itself (as `MessageViewModel.onCleared` does, to delete files and close the message) are not
 * waited for and can still be running in the next test: they never touch Main, and only reach the finished test's
 * fakes and files.
 */
class ViewModelsUnderTest {
    private var store = ViewModelStore()
    private val jobs = mutableListOf<Pair<String, Job>>()
    private var made = 0

    /** Makes a view model with [create], held in a store as a screen's would be, so [clear] runs its `onCleared`. */
    fun <T : ViewModel> make(
        type: KClass<T>,
        create: () -> T,
    ): T {
        val key = "${type.simpleName} #${made++}"
        val factory = viewModelFactory { addInitializer(type) { create() } }
        val vm = ViewModelProvider(store, factory)[key, type.java]
        jobs += key to vm.viewModelScope.coroutineContext.job
        return vm
    }

    /**
     * Clears every view model made since the last call, then waits until none of their coroutines is left. An
     * `onCleared` that throws is rethrown once the wait is over; the view models it kept the store from clearing are
     * cancelled instead. Throws, naming the view models whose work is still running, if the wait takes longer than
     * [CLEAR_TIMEOUT_MS] (work under `NonCancellable` waiting on a fake, say). Each call starts a new store, so one
     * test's failed teardown never reaches the next test.
     */
    fun clear() {
        val running = jobs.toList()
        jobs.clear()
        val cleared = store
        store = ViewModelStore()
        val failure = runCatching { cleared.clear() }.exceptionOrNull()
        if (failure != null) running.forEach { it.second.cancel() }
        runBlocking { withTimeoutOrNull(CLEAR_TIMEOUT_MS) { running.map { it.second }.joinAll() } }
        val left = running.filterNot { it.second.isCompleted }.map { it.first }
        val stuck =
            left.takeIf { it.isNotEmpty() }?.let {
                IllegalStateException("still running ${CLEAR_TIMEOUT_MS / 1000} s after they were cleared: $it")
            }
        if (failure != null) {
            stuck?.let(failure::addSuppressed)
            throw failure
        }
        if (stuck != null) throw stuck
    }

    private companion object {
        const val CLEAR_TIMEOUT_MS = 10_000L
    }
}
