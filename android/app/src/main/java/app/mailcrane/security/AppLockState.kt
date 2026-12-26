package app.mailcrane.security

/**
 * The app lock's rules (M5-03), with no Android types so they can be unit-tested.
 *
 * - With the lock on, the app starts locked (so it is locked after process death too).
 * - Going to the background starts the clock; coming back after [timeoutMs] or more locks it.
 *   A timeout of 0 means "immediately".
 * - While the system unlock prompt is open the app can briefly go to the background (the device
 *   PIN screen is another app); that must not count, or "immediately" would lock again straight
 *   after every unlock. It counts once the prompt ends with no success (#2777 review): a cancel,
 *   or a reader prompt whose pause ran out, maybe after Home, proves nobody is the owner.
 *
 * [now] is a monotonic clock in milliseconds (`SystemClock.elapsedRealtime()` on a device), so
 * changing the phone's time can't shorten the timeout.
 */
class AppLockState(
    private val now: () -> Long,
) {
    /** Whether content must be covered. */
    var locked: Boolean = true
        private set

    private var enabled: Boolean = false
    private var timeoutMs: Long = 0
    private var backgroundSince: Long? = null
    private var authenticating = false

    // While a prompt is open (#2777 review): when the app last went to the background, if it is there now, and the
    // longest trip there it has come back from. They count only if the prompt ends with no success.
    private var awaySince: Long? = null
    private var longestTrip: Long? = null

    /**
     * Applies the user's settings. Called once they've loaded at start-up (until then the app shows
     * nothing) and again whenever they change. Turning the lock on doesn't lock the app that's
     * already open: the user has just authenticated to turn it on.
     */
    fun configure(
        enabled: Boolean,
        timeoutMs: Long,
        coldStart: Boolean,
    ) {
        this.timeoutMs = timeoutMs.coerceAtLeast(0)
        if (!enabled) {
            locked = false
        } else if (coldStart) {
            locked = true
        }
        this.enabled = enabled
    }

    /** The app went to the background. */
    fun onBackground() {
        if (!enabled || locked) return
        if (authenticating) {
            awaySince = now()
            return
        }
        backgroundSince = now()
    }

    /** The app came back to the foreground. */
    fun onForeground() {
        if (authenticating) {
            awaySince?.let { since ->
                // A clock that went backwards (it shouldn't) counts as "long enough".
                val trip = (now() - since).let { if (it < 0) Long.MAX_VALUE else it }
                longestTrip = maxOf(longestTrip ?: 0, trip)
            }
            awaySince = null
            return
        }
        val since = backgroundSince ?: return
        backgroundSince = null
        if (!enabled) return
        val away = now() - since
        // A clock that went backwards (it shouldn't) counts as "long enough".
        if (away < 0 || away >= timeoutMs) locked = true
    }

    /** The system unlock prompt is about to open. */
    fun beginAuthentication() {
        if (!authenticating) {
            // Opened while the app is away: that time away still counts if the prompt ends with no success.
            awaySince = backgroundSince
            backgroundSince = null
            longestTrip = null
        }
        authenticating = true
    }

    /**
     * One of several prompts holding the pause succeeded (#2777 review): its owner is here, so the time away while
     * they were open no longer counts, though another prompt still holds the pause.
     */
    fun forgetAway() {
        if (!authenticating) return
        awaySince = null
        longestTrip = null
    }

    /**
     * The prompt closed: successfully ([success]) or not (cancelled, too many tries, or a reader prompt's pause that
     * ran out). With no success the time away while it was open counts as usual (#2777 review): a trip back from that
     * reached the timeout locks, and if the app is away still the clock runs from when it left.
     */
    fun endAuthentication(success: Boolean) {
        val away = awaySince
        val trip = longestTrip
        authenticating = false
        awaySince = null
        longestTrip = null
        backgroundSince = null
        if (success) {
            locked = false
            return
        }
        if (!enabled || locked) return
        if (trip != null && trip >= timeoutMs) locked = true
        if (away != null && !locked) backgroundSince = away
    }
}

/** The "Lock after" choices, in seconds; 0 is "immediately". */
val APP_LOCK_TIMEOUT_CHOICES = listOf(0, 60, 300, 900, 3600)

/** The default "Lock after": 1 minute. */
const val DEFAULT_APP_LOCK_TIMEOUT_SECONDS = 60
