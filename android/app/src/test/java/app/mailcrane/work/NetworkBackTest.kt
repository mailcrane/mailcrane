package app.mailcrane.work

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** When the outbox's retry delays are reset (#1307 review): only when the network comes back after none. */
class NetworkBackTest {
    @Test
    fun registering_with_a_network_does_not_reset() {
        val back = NetworkBack(initiallyOffline = false)
        // The callback fires once when it's registered.
        assertFalse(back.onAvailable())
    }

    @Test
    fun switching_from_wifi_to_mobile_does_not_reset() {
        val back = NetworkBack(initiallyOffline = false)
        assertFalse(back.onAvailable())
        // Wi-Fi goes while mobile data takes over: the default network changes, it was never offline.
        back.onLost(noNetworkLeft = false)
        assertFalse(back.onAvailable())
    }

    @Test
    fun losing_the_network_then_getting_it_back_resets_once() {
        val back = NetworkBack(initiallyOffline = false)
        assertFalse(back.onAvailable())
        back.onLost(noNetworkLeft = true)
        assertTrue(back.onAvailable())
        // Back already: the next default-network change just sends.
        assertFalse(back.onAvailable())
    }

    @Test
    fun starting_offline_then_getting_a_network_resets() {
        val back = NetworkBack(initiallyOffline = true)
        assertTrue(back.onAvailable())
        assertFalse(back.onAvailable())
    }
}
