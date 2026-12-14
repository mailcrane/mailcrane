package app.mailcrane.security

import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/**
 * Screens that ask for a secure window while they are shown, whatever the app lock says: a password field, which
 * the user can reveal, so it never shows in the Recents thumbnail, a screenshot or a recording (#2316). Process
 * wide, so a field needs no plumbing to reach the Activity; a request is only ever open while it is composed.
 */
class SecureWindowRequests {
    private val open = MutableStateFlow(0)

    /** How many requests are open. */
    val count: StateFlow<Int> = open.asStateFlow()

    /** Opens a request; the returned function closes it, once, however often it is called. */
    fun request(): () -> Unit {
        open.update { it + 1 }
        var closed = false
        return {
            if (!closed) {
                closed = true
                open.update { it - 1 }
            }
        }
    }

    companion object {
        /** The one the app's screens and [app.mailcrane.MainActivity] share. */
        val App = SecureWindowRequests()
    }
}

/** The requests a screen's password field opens: the app's own, unless a test provides its own. */
val LocalSecureWindowRequests = staticCompositionLocalOf { SecureWindowRequests.App }

/** Keeps the window secure while this is composed (#2316): call it next to every password field. */
@Composable
fun SecureWindowWhileShown() {
    val requests = LocalSecureWindowRequests.current
    DisposableEffect(requests) {
        val close = requests.request()
        onDispose { close() }
    }
}

/**
 * Sets FLAG_SECURE while [lockSecure] asks for it (app lock on, screenshots not allowed: M5-03) or any of
 * [requests] is open (#2316), and clears it otherwise.
 */
fun ComponentActivity.keepWindowSecure(
    lockSecure: Flow<Boolean>,
    requests: SecureWindowRequests = SecureWindowRequests.App,
) {
    lifecycleScope.launch {
        combine(lockSecure, requests.count) { lock, open -> lock || open > 0 }
            .distinctUntilChanged()
            .collect { secure ->
                if (secure) {
                    window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
                } else {
                    window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
                }
            }
    }
}
