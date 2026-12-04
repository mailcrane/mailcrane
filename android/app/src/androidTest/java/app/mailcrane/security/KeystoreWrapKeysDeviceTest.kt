package app.mailcrane.security

import android.app.KeyguardManager
import android.content.Context
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import app.mailcrane.core.KeyWrapException
import app.mailcrane.core.KeyWrapPolicy
import app.mailcrane.core.KeyWrapState
import app.mailcrane.core.WrappedSecret
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Assume.assumeFalse
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import java.security.KeyStore
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicInteger
import javax.crypto.SecretKey
import kotlin.concurrent.thread

/**
 * #675 on a device (AndroidKeyStore isn't under Robolectric): [KeystoreWrapKeys] behind [GuardedKeyWrap], which is
 * what the core calls, over test aliases so the app's own keys are never touched.
 *
 * The screen-lock cases set a PIN on the device through `locksettings`, unlock the keyguard with it (which gives
 * the Keystore a fresh authentication, opening the key's window), and clear the PIN afterwards. They need a device
 * with no screen lock of its own (the emulator's default); on one that has a lock they're skipped.
 */
@RunWith(AndroidJUnit4::class)
class KeystoreWrapKeysDeviceTest {
    private val context: Context = ApplicationProvider.getApplicationContext()
    private val keyguard = context.getSystemService(KeyguardManager::class.java)
    private val plainAlias = "mailcrane_at_rest_test_v1"
    private val authAlias = "mailcrane_at_rest_auth_test_v1"
    private val creates = AtomicInteger()
    private val keys = KeystoreWrapKeys(plainAlias, authAlias)

    /** Counts the keys made, so the concurrency case can tell one creation from two. */
    private val counting =
        object : WrapKeys by keys {
            override fun create(policy: KeyWrapPolicy) {
                creates.incrementAndGet()
                keys.create(policy)
            }
        }
    private val kw = GuardedKeyWrap(counting)
    private val aad = "mailcrane/test aad".toByteArray()
    private val secret = "an unlocked secret key".toByteArray()
    private var pinSet = false

    @Before
    fun setUp() = deleteAliases()

    @After
    fun tearDown() {
        deleteAliases()
        if (pinSet) clearPin()
    }

    @Test
    fun aPlainKeyRoundTrips() {
        assertEquals(KeyWrapState.MISSING, kw.keyState(KeyWrapPolicy.PLAIN))
        kw.createKey(KeyWrapPolicy.PLAIN)
        assertEquals(KeyWrapState.PRESENT, kw.keyState(KeyWrapPolicy.PLAIN))
        val blob = wrap(KeyWrapPolicy.PLAIN)
        assertEquals("a 96-bit nonce", 12, blob.nonce.size)
        assertEquals("the plaintext and a 16-byte tag", secret.size + 16, blob.ciphertext.size)
        assertArrayEquals(secret, unwrap(KeyWrapPolicy.PLAIN, blob))
        // A fresh nonce every time, picked by the Keystore.
        assertFalse(blob.nonce.contentEquals(wrap(KeyWrapPolicy.PLAIN).nonce))
        // Non-extractable: AndroidKeyStore keys never hand out their bytes.
        assertNull((keyStore().getKey(plainAlias, null) as SecretKey).encoded)
    }

    @Test
    fun aScreenLockKeyRoundTripsWithinTheWindow() {
        setPin()
        kw.createKey(KeyWrapPolicy.SCREEN_LOCK)
        // Present whether or not the window is open: asking never needs the screen lock.
        assertEquals(KeyWrapState.PRESENT, kw.keyState(KeyWrapPolicy.SCREEN_LOCK))
        unlockKeyguard()
        val blob = wrap(KeyWrapPolicy.SCREEN_LOCK)
        assertEquals(12, blob.nonce.size)
        assertArrayEquals(secret, unwrap(KeyWrapPolicy.SCREEN_LOCK, blob))
    }

    @Test
    fun aWrongAadIsAMismatch() {
        kw.createKey(KeyWrapPolicy.PLAIN)
        val blob = wrap(KeyWrapPolicy.PLAIN)
        val wrongAad = aad.copyOf().also { it[0] = (it[0].toInt() xor 1).toByte() }
        expectError<KeyWrapException.Mismatch> {
            kw.unwrap(KeyWrapPolicy.PLAIN, wrongAad, blob.nonce, blob.ciphertext)
        }
        expectError<KeyWrapException.Mismatch> {
            kw.unwrap(KeyWrapPolicy.PLAIN, ByteArray(0), blob.nonce, blob.ciphertext)
        }
        // The blob itself is still good.
        assertArrayEquals(secret, unwrap(KeyWrapPolicy.PLAIN, blob))
    }

    @Test
    fun aDeletedAliasIsInvalidated() {
        kw.createKey(KeyWrapPolicy.PLAIN)
        val blob = wrap(KeyWrapPolicy.PLAIN)
        // Lost from outside (a data clear, a device transfer): the alias is gone while a blob exists.
        keyStore().deleteEntry(plainAlias)
        assertEquals(KeyWrapState.MISSING, kw.keyState(KeyWrapPolicy.PLAIN))
        expectError<KeyWrapException.Invalidated> { unwrap(KeyWrapPolicy.PLAIN, blob) }
        // wrap never makes a key: blobs the lost one wrapped may still exist.
        expectError<KeyWrapException.Invalidated> { wrap(KeyWrapPolicy.PLAIN) }
        assertEquals("only the first key was made", 1, creates.get())
        // Deleting a missing key is fine, and a new key can then be made.
        kw.deleteKey(KeyWrapPolicy.PLAIN)
        kw.createKey(KeyWrapPolicy.PLAIN)
        assertArrayEquals(secret, unwrap(KeyWrapPolicy.PLAIN, wrap(KeyWrapPolicy.PLAIN)))
    }

    @Test
    fun concurrentFirstWrapsCreateOneKey() {
        // Each thread does what the core's wrap_secret does on a first wrap: make the key if it's missing, then
        // wrap. A second key would replace the first, and the first thread's blob would never unwrap.
        repeat(ROUNDS) { round ->
            deleteAliases()
            creates.set(0)
            val start = CountDownLatch(1)
            val failures = ConcurrentLinkedQueue<Throwable>()
            val blobs = ConcurrentLinkedQueue<WrappedSecret>()
            val workers =
                List(THREADS) {
                    thread {
                        try {
                            start.await()
                            if (kw.keyState(KeyWrapPolicy.PLAIN) ==
                                KeyWrapState.MISSING
                            ) {
                                kw.createKey(KeyWrapPolicy.PLAIN)
                            }
                            blobs += wrap(KeyWrapPolicy.PLAIN)
                        } catch (e: Throwable) {
                            failures += e
                        }
                    }
                }
            start.countDown()
            workers.forEach { it.join() }
            assertTrue("round $round: $failures", failures.isEmpty())
            assertEquals("round $round: one key made", 1, creates.get())
            assertEquals(THREADS, blobs.size)
            blobs.forEach { assertArrayEquals("round $round", secret, unwrap(KeyWrapPolicy.PLAIN, it)) }
        }
    }

    @Test
    fun aBlobUnderOnePolicyDoesntUnwrapUnderTheOther() {
        setPin()
        kw.createKey(KeyWrapPolicy.PLAIN)
        kw.createKey(KeyWrapPolicy.SCREEN_LOCK)
        unlockKeyguard()
        val plainBlob = wrap(KeyWrapPolicy.PLAIN)
        val authBlob = wrap(KeyWrapPolicy.SCREEN_LOCK)
        expectError<KeyWrapException.Mismatch> { unwrap(KeyWrapPolicy.SCREEN_LOCK, plainBlob) }
        expectError<KeyWrapException.Mismatch> { unwrap(KeyWrapPolicy.PLAIN, authBlob) }
        // Each still unwraps under its own.
        assertArrayEquals(secret, unwrap(KeyWrapPolicy.PLAIN, plainBlob))
        assertArrayEquals(secret, unwrap(KeyWrapPolicy.SCREEN_LOCK, authBlob))
    }

    @Test
    fun removingTheScreenLockInvalidatesOnlyTheScreenLockKey() {
        // #1484: an invalidated key must reach the core as Invalidated (so the user can clear the unusable
        // secrets and start again), never as a transient Failed.
        setPin()
        kw.createKey(KeyWrapPolicy.PLAIN)
        kw.createKey(KeyWrapPolicy.SCREEN_LOCK)
        unlockKeyguard()
        val plainBlob = wrap(KeyWrapPolicy.PLAIN)
        val authBlob = wrap(KeyWrapPolicy.SCREEN_LOCK)
        clearPin()
        expectError<KeyWrapException.Invalidated> { unwrap(KeyWrapPolicy.SCREEN_LOCK, authBlob) }
        // The key is gone or unusable; either way it reads as missing or invalidated, never as present.
        try {
            assertEquals(KeyWrapState.MISSING, kw.keyState(KeyWrapPolicy.SCREEN_LOCK))
        } catch (e: KeyWrapException.Invalidated) {
            // Also right.
        }
        // The plain key, and what it wrapped, are untouched.
        assertArrayEquals(secret, unwrap(KeyWrapPolicy.PLAIN, plainBlob))
    }

    private fun wrap(policy: KeyWrapPolicy): WrappedSecret = kw.wrap(policy, aad, secret.copyOf())

    private fun unwrap(
        policy: KeyWrapPolicy,
        blob: WrappedSecret,
    ): ByteArray = kw.unwrap(policy, aad, blob.nonce, blob.ciphertext)

    private inline fun <reified E : KeyWrapException> expectError(block: () -> Unit) {
        try {
            block()
        } catch (e: KeyWrapException) {
            if (e is E) return
            fail("expected ${E::class.simpleName}, got $e")
        }
        fail("expected ${E::class.simpleName}, got a result")
    }

    private fun keyStore(): KeyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    private fun deleteAliases() {
        val store = keyStore()
        listOf(plainAlias, authAlias).forEach { if (store.containsAlias(it)) store.deleteEntry(it) }
    }

    private fun shell(command: String): String {
        val fd = InstrumentationRegistry.getInstrumentation().uiAutomation.executeShellCommand(command)
        return ParcelFileDescriptor.AutoCloseInputStream(fd).use { it.readBytes().toString(Charsets.UTF_8) }
    }

    /** Sets [PIN] as the screen lock; skips the test on a device that already has a lock of its own. */
    private fun setPin() {
        assumeFalse("the device has a screen lock of its own", keyguard.isDeviceSecure)
        shell("locksettings set-pin $PIN")
        pinSet = true
        assertTrue("locksettings set-pin didn't take", keyguard.isDeviceSecure)
    }

    private fun clearPin() {
        shell("locksettings clear --old $PIN")
        pinSet = false
        assertFalse("locksettings clear didn't take", keyguard.isDeviceSecure)
    }

    /** Locks the screen and unlocks it with [PIN]: a fresh authentication, which opens the key's window. */
    private fun unlockKeyguard() {
        shell("input keyevent KEYCODE_SLEEP")
        waitFor("the keyguard to lock") { keyguard.isKeyguardLocked }
        shell("input keyevent KEYCODE_WAKEUP")
        shell("wm dismiss-keyguard")
        SystemClock.sleep(UI_SETTLE_MS)
        shell("input text $PIN")
        shell("input keyevent KEYCODE_ENTER")
        waitFor("the keyguard to unlock") { !keyguard.isKeyguardLocked }
    }

    private fun waitFor(
        what: String,
        condition: () -> Boolean,
    ) {
        val deadline = SystemClock.uptimeMillis() + WAIT_MS
        while (!condition()) {
            if (SystemClock.uptimeMillis() > deadline) fail("timed out waiting for $what")
            SystemClock.sleep(POLL_MS)
        }
    }

    private companion object {
        const val PIN = "4729"
        const val ROUNDS = 5
        const val THREADS = 8

        // Past the default 5 s lock-after-sleep delay.
        const val WAIT_MS = 15_000L
        const val POLL_MS = 100L
        const val UI_SETTLE_MS = 1_000L
    }
}
