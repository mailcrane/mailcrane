package app.mailcrane.work

/**
 * Decides when the network has come back (#1307), from the default-network callback's events. Only a
 * network that comes after none resets the outbox's retry delays: the callback also fires when it's
 * registered and when the default network changes (Wi-Fi to mobile), and resetting then would retry a down
 * server every 30 seconds instead of backing off.
 *
 * [initiallyOffline]: whether the device had no network when the callback was registered.
 */
internal class NetworkBack(
    initiallyOffline: Boolean,
) {
    private var offline = initiallyOffline

    /** A network is available. True when it came back after none: reset the delays, then send. */
    @Synchronized
    fun onAvailable(): Boolean {
        val back = offline
        offline = false
        return back
    }

    /**
     * A network was lost. [noNetworkLeft]: the device has no active network now. A network that goes while
     * another takes over (Wi-Fi drops, mobile data stays) isn't "offline" (#1307 review).
     */
    @Synchronized
    fun onLost(noNetworkLeft: Boolean) {
        if (noNetworkLeft) offline = true
    }
}
