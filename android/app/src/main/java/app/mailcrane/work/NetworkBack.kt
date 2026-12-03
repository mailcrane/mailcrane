package app.mailcrane.work

/**
 * Decides when the network has come back (#1307), from the default-network callback's events. Only a
 * network that comes after none resets the outbox's retry delays: the callback also fires when it's
 * registered and when the default network changes (Wi-Fi to mobile), and resetting then would retry a down
 * server every 30 seconds instead of backing off.
 *
 * Works from the callback's own events alone: asking ConnectivityManager inside a callback is racy, as it can
 * still report the network being lost (#1307 review). [N] is the network's type (android.net.Network).
 *
 * [initiallyOffline]: whether the device had no network when the callback was registered.
 */
internal class NetworkBack<N : Any>(
    initiallyOffline: Boolean,
) {
    private var offline = initiallyOffline
    private var current: N? = null

    /** [network] is the default network now. True when it came back after none: reset the delays, then send. */
    @Synchronized
    fun onAvailable(network: N): Boolean {
        val back = offline
        offline = false
        current = network
        return back
    }

    /**
     * [network] was lost. Offline only if it was still the default network: one that goes after another took
     * over (Wi-Fi drops, mobile data stays) leaves the device online (#1307 review).
     */
    @Synchronized
    fun onLost(network: N) {
        if (current == null || network == current) {
            offline = true
            current = null
        }
    }
}
