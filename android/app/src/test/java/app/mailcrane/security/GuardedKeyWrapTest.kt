package app.mailcrane.security

import android.app.Application
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.UserNotAuthenticatedException
import app.mailcrane.core.KeyWrapException
import app.mailcrane.core.KeyWrapPolicy
import app.mailcrane.core.KeyWrapState
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.security.KeyStoreException
import java.security.UnrecoverableKeyException
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * #1425: [GuardedKeyWrap] over software AES keys. The oracle is plain JCE: what it wraps, the test decrypts
 * with its own [Cipher] and the fake's key, and what the test encrypts, it must unwrap. Robolectric gives the
 * `android.security.keystore` exception classes.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the app's own loads the native core, which unit tests don't have.
@Config(sdk = [35], application = Application::class)
class GuardedKeyWrapTest {
    /** Software AES-256 keys, one per policy, counting every call. */
    private class FakeKeys : WrapKeys {
        val keys = ConcurrentHashMap<KeyWrapPolicy, SecretKey>()
        val calls = AtomicInteger()
        val creates = AtomicInteger()

        /** Thrown from [load] while set. */
        @Volatile var loadThrows: Exception? = null

        /** Called inside [create], before the key exists. */
        @Volatile var duringCreate: () -> Unit = {}

        override fun load(policy: KeyWrapPolicy): SecretKey? {
            calls.incrementAndGet()
            loadThrows?.let { throw it }
            return keys[policy]
        }

        override fun create(policy: KeyWrapPolicy) {
            calls.incrementAndGet()
            creates.incrementAndGet()
            duringCreate()
            keys[policy] = KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()
        }

        override fun delete(policy: KeyWrapPolicy) {
            calls.incrementAndGet()
            keys.remove(policy)
        }
    }

    private val fake = FakeKeys()
    private val wrap = GuardedKeyWrap(fake, isMainThread = { false })
    private val policies = KeyWrapPolicy.entries

    private fun jceDecrypt(
        key: SecretKey,
        aad: ByteArray,
        nonce: ByteArray,
        ciphertext: ByteArray,
    ): ByteArray =
        Cipher.getInstance("AES/GCM/NoPadding").run {
            init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, nonce))
            updateAAD(aad)
            doFinal(ciphertext)
        }

    private inline fun <reified T : KeyWrapException> assertThrowsKw(block: () -> Unit): T {
        try {
            block()
        } catch (e: KeyWrapException) {
            if (e is T) return e
            fail("expected ${T::class.simpleName}, got ${e.javaClass.simpleName}")
        }
        fail("expected ${T::class.simpleName}, nothing thrown")
        throw AssertionError()
    }

    @Test
    fun `round trips under each policy, checked against plain JCE`() {
        for (policy in policies) {
            wrap.createKey(policy)
            val key = fake.keys.getValue(policy)
            for ((aad, plaintext) in listOf(
                "aad".toByteArray() to "secret key".toByteArray(),
                "aad".toByteArray() to ByteArray(0),
                ByteArray(0) to ByteArray(64 * 1024) { it.toByte() },
                byteArrayOf(0x00, 0xFF.toByte()) to "x".toByteArray(),
            )) {
                val input = plaintext.copyOf()
                val wrapped = wrap.wrap(policy, aad, input)
                assertEquals(12, wrapped.nonce.size)
                assertEquals(plaintext.size + 16, wrapped.ciphertext.size)
                assertArrayEquals(plaintext, jceDecrypt(key, aad, wrapped.nonce, wrapped.ciphertext))
                assertArrayEquals(plaintext, wrap.unwrap(policy, aad, wrapped.nonce, wrapped.ciphertext))
            }
            // What the test encrypts itself unwraps.
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, key)
            cipher.updateAAD("mine".toByteArray())
            val mine = cipher.doFinal("from the test".toByteArray())
            assertArrayEquals(
                "from the test".toByteArray(),
                wrap.unwrap(policy, "mine".toByteArray(), cipher.iv, mine),
            )
        }
    }

    @Test
    fun `a wrong AAD, a flipped bit, a wrong nonce length and the other policy are Mismatch`() {
        policies.forEach { wrap.createKey(it) }
        val aad = "aad".toByteArray()
        val w = wrap.wrap(KeyWrapPolicy.PLAIN, aad, "secret".toByteArray())
        assertThrowsKw<KeyWrapException.Mismatch> {
            wrap.unwrap(KeyWrapPolicy.PLAIN, "aae".toByteArray(), w.nonce, w.ciphertext)
        }
        for (i in w.nonce.indices) {
            val nonce = w.nonce.copyOf().also { it[i] = (it[i].toInt() xor 1).toByte() }
            assertThrowsKw<KeyWrapException.Mismatch> { wrap.unwrap(KeyWrapPolicy.PLAIN, aad, nonce, w.ciphertext) }
        }
        for (i in w.ciphertext.indices) {
            val ct = w.ciphertext.copyOf().also { it[i] = (it[i].toInt() xor 0x80).toByte() }
            assertThrowsKw<KeyWrapException.Mismatch> { wrap.unwrap(KeyWrapPolicy.PLAIN, aad, w.nonce, ct) }
        }
        for (len in listOf(0, 11, 13, 1000)) {
            assertThrowsKw<KeyWrapException.Mismatch> {
                wrap.unwrap(KeyWrapPolicy.PLAIN, aad, ByteArray(len), w.ciphertext)
            }
        }
        for (len in listOf(0, 15)) {
            assertThrowsKw<KeyWrapException.Mismatch> {
                wrap.unwrap(KeyWrapPolicy.PLAIN, aad, w.nonce, w.ciphertext.copyOf(len))
            }
        }
        assertThrowsKw<KeyWrapException.Mismatch> {
            wrap.unwrap(KeyWrapPolicy.SCREEN_LOCK, aad, w.nonce, w.ciphertext)
        }
    }

    @Test
    fun `a missing key is Missing from keyState and Invalidated from wrap and unwrap`() {
        assertEquals(KeyWrapState.MISSING, wrap.keyState(KeyWrapPolicy.PLAIN))
        assertThrowsKw<KeyWrapException.Invalidated> {
            wrap.wrap(KeyWrapPolicy.PLAIN, ByteArray(0), "s".toByteArray())
        }
        assertThrowsKw<KeyWrapException.Invalidated> {
            wrap.unwrap(KeyWrapPolicy.PLAIN, ByteArray(0), ByteArray(12), ByteArray(17))
        }
        assertEquals(0, fake.creates.get())
        // Deleting a missing key is fine; a made key is Present.
        wrap.deleteKey(KeyWrapPolicy.PLAIN)
        wrap.createKey(KeyWrapPolicy.PLAIN)
        assertEquals(KeyWrapState.PRESENT, wrap.keyState(KeyWrapPolicy.PLAIN))
        assertEquals(KeyWrapState.MISSING, wrap.keyState(KeyWrapPolicy.SCREEN_LOCK))
    }

    @Test
    fun `platform exceptions map by class, never by message`() {
        wrap.createKey(KeyWrapPolicy.PLAIN)
        val w = wrap.wrap(KeyWrapPolicy.PLAIN, ByteArray(0), "s".toByteArray())
        val calls: List<() -> Unit> =
            listOf(
                { wrap.keyState(KeyWrapPolicy.PLAIN) },
                { wrap.createKey(KeyWrapPolicy.SCREEN_LOCK) },
                { wrap.wrap(KeyWrapPolicy.PLAIN, ByteArray(0), "s".toByteArray()) },
                { wrap.unwrap(KeyWrapPolicy.PLAIN, ByteArray(0), w.nonce, w.ciphertext) },
            )

        fake.loadThrows = KeyPermanentlyInvalidatedException(MARKER)
        calls.forEach { assertThrowsKw<KeyWrapException.Invalidated>(it) }

        // A key store that can't be reached right now is Failed, never Invalidated: Invalidated lets the
        // core clear secret keys for good (UnrecoverableKeyException: spec amended by the lead, 4 Dec).
        val transient = listOf(KeyStoreException(MARKER), UnrecoverableKeyException(MARKER))
        for (thrown in transient) {
            fake.loadThrows = thrown
            for (call in calls) {
                val e = assertThrowsKw<KeyWrapException.Failed>(call)
                assertEquals(thrown.javaClass.simpleName, e.reason)
                assertFalse(e.message.orEmpty().contains(MARKER))
                assertFalse(e.toString().contains(MARKER))
                assertNull(e.cause)
            }
        }
        // A lookup that throws is never Missing.
        fake.loadThrows = IllegalStateException(MARKER)
        val e = assertThrowsKw<KeyWrapException.Failed> { wrap.keyState(KeyWrapPolicy.SCREEN_LOCK) }
        assertEquals("IllegalStateException", e.reason)
        assertNull(e.cause)

        fake.loadThrows = UserNotAuthenticatedException(MARKER)
        assertThrowsKw<KeyWrapException.AuthenticationRequired> {
            wrap.unwrap(KeyWrapPolicy.PLAIN, ByteArray(0), w.nonce, w.ciphertext)
        }
        fake.loadThrows = null
    }

    @Test
    fun `keyState probes the key, and a key behind the screen lock is Present`() {
        val probing =
            object : WrapKeys {
                var initThrows: Exception? = null

                override fun load(policy: KeyWrapPolicy): SecretKey = ThrowingKey { initThrows }

                override fun create(policy: KeyWrapPolicy) = Unit

                override fun delete(policy: KeyWrapPolicy) = Unit
            }
        val kw = GuardedKeyWrap(probing, isMainThread = { false })
        probing.initThrows = UserNotAuthenticatedException(MARKER)
        assertEquals(KeyWrapState.PRESENT, kw.keyState(KeyWrapPolicy.SCREEN_LOCK))
        probing.initThrows = KeyPermanentlyInvalidatedException(MARKER)
        assertThrowsKw<KeyWrapException.Invalidated> { kw.keyState(KeyWrapPolicy.SCREEN_LOCK) }
        // From unwrap, the screen lock is needed first.
        probing.initThrows = UserNotAuthenticatedException(MARKER)
        assertThrowsKw<KeyWrapException.AuthenticationRequired> {
            kw.unwrap(KeyWrapPolicy.SCREEN_LOCK, ByteArray(0), ByteArray(12), ByteArray(16))
        }
    }

    @Test
    fun `on the main thread every call fails without touching the keys`() {
        val onMain = GuardedKeyWrap(fake, isMainThread = { true })
        val input = "secret".toByteArray()
        val calls: List<() -> Unit> =
            listOf(
                { onMain.keyState(KeyWrapPolicy.PLAIN) },
                { onMain.createKey(KeyWrapPolicy.PLAIN) },
                { onMain.deleteKey(KeyWrapPolicy.PLAIN) },
                { onMain.wrap(KeyWrapPolicy.PLAIN, ByteArray(0), input) },
                { onMain.unwrap(KeyWrapPolicy.PLAIN, ByteArray(0), ByteArray(12), ByteArray(16)) },
            )
        for (call in calls) {
            assertEquals(GuardedKeyWrap.MAIN_THREAD, assertThrowsKw<KeyWrapException.Failed>(call).reason)
        }
        assertEquals(0, fake.calls.get())
        assertTrue(input.all { it == 0.toByte() })
        // The default check: Robolectric runs the test on the main looper's thread.
        val byDefault = GuardedKeyWrap(fake)
        assertThrowsKw<KeyWrapException.Failed> { byDefault.keyState(KeyWrapPolicy.PLAIN) }
        assertEquals(0, fake.calls.get())
    }

    @Test
    fun `two first calls at once make one key`() {
        val bothIn = CountDownLatch(2)
        val pool = Executors.newFixedThreadPool(2)
        // Slow enough that, without the lock, both callers would see no key and make one each.
        fake.duringCreate = { Thread.sleep(50) }
        try {
            val results =
                (1..2).map {
                    pool.submit {
                        bothIn.countDown()
                        bothIn.await(5, TimeUnit.SECONDS)
                        wrap.createKey(KeyWrapPolicy.PLAIN)
                    }
                }
            results.forEach { it.get(10, TimeUnit.SECONDS) }
        } finally {
            pool.shutdownNow()
        }
        assertEquals(1, fake.creates.get())
        wrap.createKey(KeyWrapPolicy.PLAIN)
        assertEquals(1, fake.creates.get())
    }

    @Test
    fun `eight threads round trip at once`() {
        policies.forEach { wrap.createKey(it) }
        val pool = Executors.newFixedThreadPool(8)
        try {
            val results =
                (0 until 8).map { t ->
                    pool.submit {
                        val policy = policies[t % policies.size]
                        repeat(50) { i ->
                            val plaintext = "thread $t round $i".toByteArray()
                            val aad = byteArrayOf(t.toByte(), i.toByte())
                            val w = wrap.wrap(policy, aad, plaintext.copyOf())
                            assertArrayEquals(plaintext, wrap.unwrap(policy, aad, w.nonce, w.ciphertext))
                        }
                    }
                }
            results.forEach { it.get(30, TimeUnit.SECONDS) }
        } finally {
            pool.shutdownNow()
        }
    }

    @Test
    fun `the wrap input is zeroed on success and on failure`() {
        wrap.createKey(KeyWrapPolicy.PLAIN)
        val ok = "secret".toByteArray()
        wrap.wrap(KeyWrapPolicy.PLAIN, ByteArray(0), ok)
        assertTrue(ok.all { it == 0.toByte() })

        val missing = "secret".toByteArray()
        assertThrowsKw<KeyWrapException.Invalidated> { wrap.wrap(KeyWrapPolicy.SCREEN_LOCK, ByteArray(0), missing) }
        assertTrue(missing.all { it == 0.toByte() })

        val broken = "secret".toByteArray()
        fake.loadThrows = KeyStoreException(MARKER)
        assertThrowsKw<KeyWrapException.Failed> { wrap.wrap(KeyWrapPolicy.PLAIN, ByteArray(0), broken) }
        assertTrue(broken.all { it == 0.toByte() })
        fake.loadThrows = null
    }

    /** A key whose every use in `Cipher.init` throws what [error] gives. */
    private class ThrowingKey(
        private val error: () -> Exception?,
    ) : SecretKey {
        // Whichever of these a provider reads first throws, so `Cipher.init` throws it.
        override fun getAlgorithm(): String {
            error()?.let { throw it }
            return "AES"
        }

        override fun getFormat(): String {
            error()?.let { throw it }
            return "RAW"
        }

        override fun getEncoded(): ByteArray {
            error()?.let { throw it }
            return ByteArray(32)
        }
    }

    private companion object {
        const val MARKER = "PLAINTEXT-MARKER"
    }
}
