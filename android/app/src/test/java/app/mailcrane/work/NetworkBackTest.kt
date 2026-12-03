package app.mailcrane.work

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** When the outbox's retry delays are reset (#1307 review): only when the network comes back after none. */
class NetworkBackTest {
    @Test
    fun registering_with_a_network_does_not_reset() {
        val back = NetworkBack<String>(initiallyOffline = false)
        // The callback fires once when it's registered.
        assertFalse(back.onAvailable("wifi"))
    }

    @Test
    fun switching_from_wifi_to_mobile_does_not_reset() {
        val back = NetworkBack<String>(initiallyOffline = false)
        assertFalse(back.onAvailable("wifi"))
        // Mobile data takes over as the default network, never offline in between.
        assertFalse(back.onAvailable("mobile"))
        // Wi-Fi's loss arrives after the switch: mobile is still up.
        back.onLost("wifi")
        assertFalse(back.onAvailable("mobile"))
    }

    @Test
    fun losing_the_network_then_getting_it_back_resets_once() {
        val back = NetworkBack<String>(initiallyOffline = false)
        assertFalse(back.onAvailable("wifi"))
        back.onLost("wifi")
        assertTrue(back.onAvailable("wifi"))
        // Back already: the next default-network change just sends.
        assertFalse(back.onAvailable("mobile"))
    }

    @Test
    fun starting_offline_then_getting_a_network_resets() {
        val back = NetworkBack<String>(initiallyOffline = true)
        assertTrue(back.onAvailable("wifi"))
        assertFalse(back.onAvailable("wifi"))
    }
}
