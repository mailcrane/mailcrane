package app.mailcrane.security

import android.os.SystemClock
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.ProcessLifecycleOwner
import app.mailcrane.settings.AppSettings
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.launch
import javax.inject.Inject
import javax.inject.Singleton

/** What the screen shows (M5-03). */
enum class LockUi {
    /** Settings not read yet: show nothing, so mail can't flash up before the lock. */
    LOADING,

    /** Cover everything with the lock screen. */
    LOCKED,

    /** Show the app. */
    UNLOCKED,
}

/** The lock settings the window needs: whether to block screenshots and app-switcher previews. */
data class LockWindow(
    val secure: Boolean = false,
)

/**
 * The app lock for the whole process: one instance, driven by [ProcessLifecycleOwner] (so moving
 * between the app's own screens never counts as leaving) and the user's settings. Every entry
 * point opens [app.mailcrane.MainActivity], which covers its content while [ui] is not UNLOCKED.
 */
@Singleton
class AppLock
    @Inject
    constructor(
        private val settings: AppSettings,
    ) : DefaultLifecycleObserver {
        private val state = AppLockState { SystemClock.elapsedRealtime() }
        private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
        private val uiFlow = MutableStateFlow(LockUi.LOADING)
        private val windowFlow = MutableStateFlow(LockWindow())
        private var loaded = false

        /** Whether a value from the settings file (not the defaults of a failed read) was applied. */
        private var readApplied = false

        val ui: StateFlow<LockUi> = uiFlow.asStateFlow()
        val window: StateFlow<LockWindow> = windowFlow.asStateFlow()

        /** Call once from `Application.onCreate()`. */
        fun start() {
            ProcessLifecycleOwner.get().lifecycle.addObserver(this)
            scope.launch { follow() }
        }

        /**
         * Applies the lock settings as they come. While the settings file was never read (#2716) the
         * screen stays blank for [UNREAD_GRACE_MS], as the read is tried again, rather than show mail or a
         * lock prompt nobody turned on. After that the defaults (lock off) apply, and the first value read
         * from the file is taken as a cold start: a lock that is on in the file locks then.
         */
        internal suspend fun follow() {
            combine(
                settings.settingsRead,
                settings.appLockEnabled,
                settings.appLockTimeoutSeconds,
                settings.appLockAllowScreenshots,
            ) { read, enabled, timeout, screenshots -> LockSettings(read, enabled, timeout, screenshots) }
                .collectLatest { s ->
                    if (!s.read && !loaded) delay(UNREAD_GRACE_MS)
                    val coldStart = !loaded || (s.read && !readApplied)
                    state.configure(s.enabled, s.timeoutSeconds * 1_000L, coldStart)
                    loaded = true
                    if (s.read) readApplied = true
                    windowFlow.value = LockWindow(secure = s.enabled && !s.allowScreenshots)
                    publish()
                }
        }

        private data class LockSettings(
            val read: Boolean,
            val enabled: Boolean,
            val timeoutSeconds: Int,
            val allowScreenshots: Boolean,
        )

        internal companion object {
            /** How long the screen stays blank while the settings file can't be read (#2716). */
            const val UNREAD_GRACE_MS = 10_000L
        }

        override fun onStop(owner: LifecycleOwner) {
            state.onBackground()
        }

        override fun onStart(owner: LifecycleOwner) {
            state.onForeground()
            publish()
        }

        /** The system prompt is opening. */
        fun beginAuthentication() = state.beginAuthentication()

        /** The system prompt closed. */
        fun endAuthentication(success: Boolean) {
            state.endAuthentication(success)
            publish()
        }

        private fun publish() {
            if (!loaded) return
            uiFlow.value = if (state.locked) LockUi.LOCKED else LockUi.UNLOCKED
        }
    }
