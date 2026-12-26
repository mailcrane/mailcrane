package app.mailcrane.security

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AppLockStateTest {
    private var clock = 1_000_000L
    private val state = AppLockState { clock }

    private fun away(ms: Long) {
        state.onBackground()
        clock += ms
        state.onForeground()
    }

    @Test
    fun `off by default and never locks`() {
        state.configure(enabled = false, timeoutMs = 0, coldStart = true)
        assertFalse(state.locked)
        away(10_000_000)
        assertFalse(state.locked)
    }

    @Test
    fun `cold start with the lock on is locked, so process death can't skip it`() {
        state.configure(enabled = true, timeoutMs = 3_600_000, coldStart = true)
        assertTrue(state.locked)
    }

    @Test
    fun `turning the lock on in a running app doesn't lock it`() {
        state.configure(enabled = false, timeoutMs = 60_000, coldStart = true)
        state.configure(enabled = true, timeoutMs = 60_000, coldStart = false)
        assertFalse(state.locked)
    }

    @Test
    fun `immediately locks on any return`() {
        unlockedWith(timeoutMs = 0)
        away(1)
        assertTrue(state.locked)
    }

    @Test
    fun `every timeout choice locks at the limit and not before`() {
        for (seconds in APP_LOCK_TIMEOUT_CHOICES.filter { it > 0 }) {
            val ms = seconds * 1_000L
            unlockedWith(ms)
            away(ms - 1)
            assertFalse("$seconds s: just under", state.locked)
            away(ms)
            assertTrue("$seconds s: at the limit", state.locked)
        }
    }

    @Test
    fun `short trips don't add up`() {
        unlockedWith(timeoutMs = 60_000)
        repeat(5) { away(50_000) }
        assertFalse(state.locked)
    }

    @Test
    fun `the unlock prompt sending the app to the background doesn't lock it again`() {
        state.configure(enabled = true, timeoutMs = 0, coldStart = true)
        state.beginAuthentication()
        away(5_000) // the device PIN screen covers the app
        state.endAuthentication(success = true)
        assertFalse(state.locked)
        // The prompt's own return to the foreground comes after it closed.
        state.onForeground()
        assertFalse(state.locked)
    }

    @Test
    fun `a pause that ends with no success while the app is away counts the time it has been away`() {
        // #2777 review: a reader prompt that never showed holds the pause; Home, then hours later back.
        unlockedWith(timeoutMs = 60_000)
        state.beginAuthentication()
        state.onBackground()
        clock += 30_000
        state.endAuthentication(success = false) // the pause runs out, in the background
        clock += 3_600_000
        state.onForeground()
        assertTrue(state.locked)
    }

    @Test
    fun `the clock runs from when the app left, not from when the pause ended`() {
        unlockedWith(timeoutMs = 60_000)
        state.beginAuthentication()
        state.onBackground()
        clock += 59_000
        state.endAuthentication(success = false)
        clock += 999
        state.onForeground()
        assertFalse("away 59.999 s", state.locked)
        unlockedWith(timeoutMs = 60_000)
        state.beginAuthentication()
        state.onBackground()
        clock += 59_000
        state.endAuthentication(success = false)
        clock += 1_000
        state.onForeground()
        assertTrue("away 60 s in all", state.locked)
    }

    @Test
    fun `a trip away that ended before the pause did counts when it ends with no success`() {
        unlockedWith(timeoutMs = 60_000)
        state.beginAuthentication()
        away(40_000)
        state.endAuthentication(success = false)
        assertFalse("40 s is under the timeout", state.locked)
        state.beginAuthentication()
        away(60_000)
        assertFalse("not while the prompt is open", state.locked)
        state.endAuthentication(success = false)
        assertTrue(state.locked)
    }

    @Test
    fun `with immediately, a prompt cancelled on the device PIN screen locks`() {
        // Whichever comes first, the cancel or the return: nobody proved they own the phone.
        unlockedWith(timeoutMs = 0)
        state.beginAuthentication()
        state.onBackground()
        clock += 5_000
        state.endAuthentication(success = false)
        state.onForeground()
        assertTrue("cancel, then back", state.locked)
        unlockedWith(timeoutMs = 0)
        state.beginAuthentication()
        away(5_000)
        state.endAuthentication(success = false)
        assertTrue("back, then cancel", state.locked)
    }

    @Test
    fun `each trip away counts on its own, not the time in the app between them`() {
        unlockedWith(timeoutMs = 300_000)
        state.beginAuthentication()
        away(2_000)
        clock += 360_000 // in the app, the pause still held
        state.onBackground()
        state.endAuthentication(success = false)
        clock += 2_000
        state.onForeground()
        assertFalse(state.locked)
    }

    @Test
    fun `a success forgets the time away while the prompt was open`() {
        unlockedWith(timeoutMs = 60_000)
        state.beginAuthentication()
        away(10_000_000)
        state.onBackground()
        state.endAuthentication(success = true)
        clock += 1_000
        state.onForeground()
        assertFalse(state.locked)
    }

    @Test
    fun `a success among several prompts forgets the time away, though the pause goes on`() {
        // Card B's PIN works while card A's unseen prompt still holds the pause; A's later end mustn't lock.
        unlockedWith(timeoutMs = 0)
        state.beginAuthentication()
        away(3_000)
        state.forgetAway()
        clock += 60_000
        state.endAuthentication(success = false)
        assertFalse(state.locked)
    }

    @Test
    fun `time away before a prompt began counts if it ends with no success`() {
        unlockedWith(timeoutMs = 60_000)
        state.onBackground()
        clock += 7_200_000
        state.beginAuthentication() // a late start, while the app is still away
        state.onForeground()
        assertFalse("not while the prompt is open", state.locked)
        state.endAuthentication(success = false)
        assertTrue(state.locked)
    }

    @Test
    fun `time away before a prompt began counts from when the app left if it is away still`() {
        unlockedWith(timeoutMs = 60_000)
        state.onBackground()
        clock += 30_000
        state.beginAuthentication()
        state.endAuthentication(success = false)
        clock += 30_000
        state.onForeground()
        assertTrue("60 s in all", state.locked)
    }

    @Test
    fun `a cancelled prompt stays locked`() {
        state.configure(enabled = true, timeoutMs = 0, coldStart = true)
        state.beginAuthentication()
        state.endAuthentication(success = false)
        assertTrue(state.locked)
    }

    @Test
    fun `turning the lock off unlocks`() {
        state.configure(enabled = true, timeoutMs = 0, coldStart = true)
        state.configure(enabled = false, timeoutMs = 0, coldStart = false)
        assertFalse(state.locked)
    }

    @Test
    fun `a clock that goes backwards locks`() {
        unlockedWith(timeoutMs = 3_600_000)
        state.onBackground()
        clock -= 10
        state.onForeground()
        assertTrue(state.locked)
    }

    private fun unlockedWith(timeoutMs: Long) {
        state.configure(enabled = true, timeoutMs = timeoutMs, coldStart = true)
        state.beginAuthentication()
        state.endAuthentication(success = true)
        assertFalse(state.locked)
    }
}
