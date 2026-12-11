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
 */
class ViewModelsUnderTest {
    private val store = ViewModelStore()
    private val jobs = mutableListOf<Job>()
    private var made = 0

    /** Makes a view model with [create], held in a store as a screen's would be, so [clear] runs its `onCleared`. */
    fun <T : ViewModel> make(
        type: KClass<T>,
        create: () -> T,
    ): T {
        val factory = viewModelFactory { addInitializer(type) { create() } }
        val vm = ViewModelProvider(store, factory)["vm${made++}", type.java]
        jobs += vm.viewModelScope.coroutineContext.job
        return vm
    }

    /** Clears every view model made since the last call, then waits until none of their coroutines is left. */
    fun clear() {
        val running = jobs.toList()
        jobs.clear()
        store.clear()
        val ended = runBlocking { withTimeoutOrNull(CLEAR_TIMEOUT_MS) { running.joinAll() } }
        checkNotNull(ended) { "a view model's work was still running ${CLEAR_TIMEOUT_MS / 1000} s after it was cleared" }
    }

    private companion object {
        const val CLEAR_TIMEOUT_MS = 10_000L
    }
}
