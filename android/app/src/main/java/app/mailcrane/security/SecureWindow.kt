package app.mailcrane.security

import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.updateAndGet
import kotlinx.coroutines.launch
import java.util.concurrent.CopyOnWriteArraySet

/**
 * Screens that ask for a secure window while they are shown, whatever the app lock says: a password field, which
 * the user can reveal, so it never shows in the Recents thumbnail, a screenshot or a recording (#2316). Process
 * wide, so a field needs no plumbing to reach the Activity; a request is only ever open while it is composed.
 * Main thread only, as composition is.
 */
class SecureWindowRequests {
    private val open = MutableStateFlow(0)
    private val listeners = CopyOnWriteArraySet<(Boolean) -> Unit>()

    /** How many requests are open. */
    val count: StateFlow<Int> = open.asStateFlow()

    /** Opens a request; the returned function closes it, once, however often it is called. */
    fun request(): () -> Unit {
        change(1)
        var closed = false
        return {
            if (!closed) {
                closed = true
                change(-1)
            }
        }
    }

    /**
     * Tells [listener] at once whether any request is open, then on every change, synchronously, so the flag is set
     * in the same frame the field first composes in, before that frame is drawn (#2316 self-review). The returned
     * function stops it.
     */
    fun listen(listener: (Boolean) -> Unit): () -> Unit {
        listeners += listener
        listener(open.value > 0)
        return { listeners -= listener }
    }

    private fun change(by: Int) {
        val now = open.updateAndGet { it + by }
        listeners.forEach { it(now > 0) }
    }

    companion object {
        /** The one the app's screens and [app.mailcrane.MainActivity] share. */
        val App = SecureWindowRequests()
    }
}

/** The requests a screen's password field opens: the app's own, unless a test provides its own. */
val LocalSecureWindowRequests = staticCompositionLocalOf { SecureWindowRequests.App }

/**
 * Keeps the window secure while this is composed (#2316): call it next to every password field. The effect runs as
 * the first composition with the field applies, before its frame is drawn.
 */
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
 * [requests] is open (#2316), and clears it otherwise; [QaCapture] (debug, emulator only) may drop the requests'
 * part, never the lock's. Call once, from `onCreate`.
 */
fun ComponentActivity.keepWindowSecure(
    lockSecure: Flow<Boolean>,
    requests: SecureWindowRequests = SecureWindowRequests.App,
) {
    var lock = false
    var requested = false
    // The debug build's emulator-only QA switch (#2886) lets a request go unsecured; the lock never is. Read once,
    // here, not per frame. The release build's answer is a constant false.
    val qaCapture = QaCapture.allowed(this)
    val apply = {
        if (lock || (requested && !qaCapture)) {
            window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        } else {
            window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
        }
    }
    val stop =
        requests.listen {
            requested = it
            apply()
        }
    lifecycle.addObserver(
        object : DefaultLifecycleObserver {
            override fun onDestroy(owner: LifecycleOwner) = stop()
        },
    )
    lifecycleScope.launch {
        lockSecure.collect {
            lock = it
            apply()
        }
    }
}
