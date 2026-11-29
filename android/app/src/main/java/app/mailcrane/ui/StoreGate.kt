package app.mailcrane.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.hilt.lifecycle.viewmodel.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import app.mailcrane.R
import app.mailcrane.core.StoreCheck
import app.mailcrane.core.StoreCheckCore
import app.mailcrane.ui.components.EmptyState
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import javax.inject.Inject

/** Opens the store once at app start (#682); null while it is being opened. */
@HiltViewModel
class StoreCheckViewModel
    @Inject
    constructor(
        private val core: StoreCheckCore,
    ) : ViewModel() {
        private val _state = MutableStateFlow<StoreCheck?>(null)
        val state: StateFlow<StoreCheck?> = _state.asStateFlow()

        private var checking: Job? = null

        init {
            check()
        }

        /** Try again, after freeing space for example. A second tap while a check runs does nothing. */
        fun retry() {
            if (checking?.isActive == true) return
            _state.value = null
            check()
        }

        private fun check() {
            // Off the main thread: an open can wait for an upgrade (#658 review). Anything unexpected (a panic
            // in the core, the library not loading) is the generic screen with Try again, never a crash at
            // start (#877 review).
            checking =
                viewModelScope.launch {
                    _state.value =
                        try {
                            core.checkStore()
                        } catch (e: CancellationException) {
                            throw e
                        } catch (_: Exception) {
                            StoreCheck.Failed
                        }
                }
        }
    }

/**
 * Shows [content] once the store opens, and says why when it can't (#682): the phone is out of space for
 * the database upgrade, or the data is from a newer version. Nothing that reads mail is composed before.
 */
@Composable
fun StoreGate(
    viewModel: StoreCheckViewModel = hiltViewModel(),
    content: @Composable () -> Unit,
) {
    val check by viewModel.state.collectAsStateWithLifecycle()
    when (val result = check) {
        StoreCheck.Ok -> content()
        // Opening: a blank frame, as while the accounts load; after a second, a big upgrade says so (#877 review).
        null -> Surface(color = MaterialTheme.colorScheme.surface) { Opening() }
        else -> Surface(color = MaterialTheme.colorScheme.surface) { StoreProblem(result, viewModel::retry) }
    }
}

/** Why the store didn't open, and Try again where trying again can help. */
@Composable
internal fun StoreProblem(
    check: StoreCheck,
    onRetry: () -> Unit,
) {
    val retry: @Composable () -> Unit = {
        Button(onClick = onRetry) { Text(stringResource(R.string.start_read_failed_retry)) }
    }
    when (check) {
        StoreCheck.DiskFull ->
            EmptyState(
                illustration = R.drawable.illustration_no_results,
                title = stringResource(R.string.store_disk_full_title),
                body = stringResource(R.string.store_disk_full_body),
                action = retry,
            )
        // No button: trying again can't help, and clearing the data is the user's choice in system settings.
        is StoreCheck.NewerSchema ->
            EmptyState(
                illustration = R.drawable.illustration_no_results,
                title = stringResource(R.string.store_newer_title),
                body = stringResource(R.string.store_newer_body),
            )
        StoreCheck.Corrupt, StoreCheck.Failed, StoreCheck.Ok ->
            EmptyState(
                illustration = R.drawable.illustration_no_results,
                title = stringResource(R.string.start_read_failed_title),
                body = stringResource(R.string.start_read_failed_body),
                action = retry,
            )
    }
}

/** What shows while the store opens: nothing at first, then "Updating your data…" if it takes a while. */
@Composable
private fun Opening() {
    var slow by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        delay(SLOW_OPEN_MS)
        slow = true
    }
    if (!slow) return
    Column(
        Modifier.fillMaxSize().padding(24.dp),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        CircularProgressIndicator()
        Text(
            stringResource(R.string.store_updating),
            style = MaterialTheme.typography.bodyLarge,
            modifier = Modifier.padding(top = 16.dp),
        )
    }
}

private const val SLOW_OPEN_MS = 1_000L
