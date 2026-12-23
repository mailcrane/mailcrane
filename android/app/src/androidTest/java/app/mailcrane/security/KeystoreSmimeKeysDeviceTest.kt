package app.mailcrane.security

import android.os.Build
import android.os.StrictMode
import android.security.keystore.StrongBoxUnavailableException
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import app.mailcrane.core.SmimeChainStatus
import app.mailcrane.core.SmimeChainUsage
import app.mailcrane.core.SmimeKeyAlgorithm
import app.mailcrane.core.SmimeKeyTransport
import app.mailcrane.core.SmimeKeysException
import app.mailcrane.core.SmimeSignatureAlgorithm
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import java.security.KeyStore
import java.security.MessageDigest
import java.security.PrivateKey
import java.security.Signature
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.security.spec.MGF1ParameterSpec
import javax.crypto.Cipher
import javax.crypto.spec.OAEPParameterSpec
import javax.crypto.spec.PSource

/**
 * #666 on a device (AndroidKeyStore isn't under Robolectric): [KeystoreSmimeKeys] behind [GuardedSmimeKeys], which is
 * what the core calls, over test aliases (account 999001) so no real key is touched. The identities are the S/MIME
 * fixtures (copies in `assets/smime`). The oracle is the certificate's public key: a signature verifies with it, and a
 * content key encrypted to it comes back.
 *
 * `keyTransportPerApiLevel` is the measurement ADR 0015's amendment records: whether OAEP with SHA-256 (and MGF1
 * SHA-256) decrypts on this level. It must where a run measured it (API 34, #2422); elsewhere it may be `Unsupported`.
 */
@RunWith(AndroidJUnit4::class)
class KeystoreSmimeKeysDeviceTest {
    private val entries = KeystoreSmimeKeys()
    private val ca = certificate("ca.der")
    private val keys = GuardedSmimeKeys(entries, PlatformCertValidator({ emptySet() }, listOf(ca)))
    private val message = "signed content".toByteArray()

    private class Identity(
        val key: PrivateKey,
        val chain: List<X509Certificate>,
    )

    private fun asset(name: String): ByteArray =
        InstrumentationRegistry
            .getInstrumentation()
            .context.assets
            .open("smime/$name")
            .use { it.readBytes() }

    private fun certificate(name: String): X509Certificate =
        CertificateFactory.getInstance("X.509").generateCertificate(asset(name).inputStream()) as X509Certificate

    private fun identity(name: String): Identity {
        val store = KeyStore.getInstance("PKCS12")
        store.load(asset(name).inputStream(), PASSWORD)
        val alias = store.aliases().toList().first { store.isKeyEntry(it) }
        return Identity(
            store.getKey(alias, PASSWORD) as PrivateKey,
            store.getCertificateChain(alias).map { it as X509Certificate },
        )
    }

    private fun import(
        alias: String,
        algorithm: SmimeKeyAlgorithm,
        identity: Identity,
    ) = keys.importPrivateKey(alias, algorithm, identity.key.encoded, identity.chain.map { it.encoded })

    private fun androidKeyStore(): KeyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    private fun failure(block: () -> Unit): SmimeKeysException {
        try {
            block()
        } catch (e: SmimeKeysException) {
            return e
        }
        fail("expected a SmimeKeysException")
        throw IllegalStateException()
    }

    @Before
    fun setUp() = deleteAliases()

    @After
    fun tearDown() = deleteAliases()

    private fun deleteAliases() {
        val store = androidKeyStore()
        for (alias in store.aliases().toList().filter { it.startsWith(TEST_PREFIX) }) store.deleteEntry(alias)
    }

    @Test
    fun anImportedKeyStaysInTheKeystore() {
        val alice = identity(ALICE)
        val pkcs8 = alice.key.encoded
        keys.importPrivateKey(RSA_ALIAS, SmimeKeyAlgorithm.RSA, pkcs8, alice.chain.map { it.encoded })
        assertTrue("zeroed once stored", pkcs8.all { it == 0.toByte() })
        val store = androidKeyStore()
        assertEquals(1, store.aliases().toList().count { it == RSA_ALIAS })
        assertNull("not extractable", (store.getKey(RSA_ALIAS, null) as PrivateKey).encoded)
        assertEquals(alice.chain.size, store.getCertificateChain(RSA_ALIAS).size)
        assertEquals(alice.chain.first(), store.getCertificate(RSA_ALIAS))
        assertTrue(keys.hasKey(RSA_ALIAS))
        assertTrue(RSA_ALIAS in keys.aliases())
        assertTrue("only our names", keys.aliases().all { it.startsWith(GuardedSmimeKeys.ALIAS_PREFIX) })
        // The emulator has a TEE; StrongBox may be absent, which the import falls back from.
        keys.hardwareBacked(RSA_ALIAS)
        keys.deleteKey(RSA_ALIAS)
        keys.deleteKey(RSA_ALIAS)
        assertFalse(keys.hasKey(RSA_ALIAS))
        assertFalse(RSA_ALIAS in androidKeyStore().aliases().toList())
    }

    /**
     * #2430: the chain imported with a key comes back from AndroidKeyStore leaf first, every certificate the `.p12`
     * held, so a signed message can carry the intermediates; reading it never unlocks the key. A missing alias is
     * [SmimeKeysException.AliasMissing].
     */
    @Test
    fun theImportedChainComesBackLeafFirst() {
        val mia = identity(MIA)
        assertEquals("leaf, inter-a, root", 3, mia.chain.size)
        import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, mia)
        val chain = keys.certificateChain(RSA_ALIAS)
        assertArrayEquals("leaf first", mia.chain.first().encoded, chain.first())
        assertEquals(
            mia.chain.map { it.encoded.toList() }.toSet(),
            chain.map { it.toList() }.toSet(),
        )
        assertTrue(failure { keys.certificateChain(EC_ALIAS) } is SmimeKeysException.AliasMissing)
        keys.deleteKey(RSA_ALIAS)
        assertTrue(failure { keys.certificateChain(RSA_ALIAS) } is SmimeKeysException.AliasMissing)
    }

    @Test
    fun withoutStrongBoxTheKeyGoesToTheTee() {
        val tried = mutableListOf<Boolean>()
        val noStrongBox =
            KeystoreSmimeKeys { alias, entry, protection, strongBox ->
                tried += strongBox
                if (strongBox) throw StrongBoxUnavailableException()
                androidKeyStore().setEntry(alias, entry, protection)
            }
        val carol = identity(CAROL)
        noStrongBox.import(EC_ALIAS, SmimeKeyAlgorithm.ECDSA_P256, carol.key.encoded, carol.chain)
        val strongBoxFirst = Build.VERSION.SDK_INT >= Build.VERSION_CODES.S
        assertEquals(if (strongBoxFirst) listOf(true, false) else listOf(false), tried)
        assertTrue(keys.hasKey(EC_ALIAS))
        // RSA never tries StrongBox: it can't hold the RSA key's SHA-1, SHA-384 and SHA-512 digests.
        tried.clear()
        val alice = identity(ALICE)
        noStrongBox.import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, alice.key.encoded, alice.chain)
        assertEquals(listOf(false), tried)
        assertTrue(keys.hasKey(RSA_ALIAS))
    }

    @Test
    fun rsaSignaturesVerify() {
        val alice = identity(ALICE)
        import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, alice)
        for ((algorithm, bits) in listOf(
            SmimeSignatureAlgorithm.RSA_PKCS1_SHA256 to 256,
            SmimeSignatureAlgorithm.RSA_PKCS1_SHA384 to 384,
            SmimeSignatureAlgorithm.RSA_PKCS1_SHA512 to 512,
        )) {
            val signature = keys.sign(RSA_ALIAS, algorithm, MessageDigest.getInstance("SHA-$bits").digest(message))
            assertTrue("$algorithm", verify("SHA${bits}withRSA", alice.chain.first(), signature))
            assertEquals(
                GuardedSmimeKeys.DIGEST_LENGTH,
                (failure { keys.sign(RSA_ALIAS, algorithm, ByteArray(20)) } as SmimeKeysException.Failed).reason,
            )
        }
    }

    @Test
    fun ecdsaSignaturesVerify() {
        for ((file, keyAlgorithm, bits) in listOf(
            Triple(CAROL, SmimeKeyAlgorithm.ECDSA_P256, 256),
            Triple(DAVE, SmimeKeyAlgorithm.ECDSA_P384, 384),
        )) {
            val identity = identity(file)
            import(EC_ALIAS, keyAlgorithm, identity)
            val algorithm =
                if (bits ==
                    256
                ) {
                    SmimeSignatureAlgorithm.ECDSA_SHA256
                } else {
                    SmimeSignatureAlgorithm.ECDSA_SHA384
                }
            val signature = keys.sign(EC_ALIAS, algorithm, MessageDigest.getInstance("SHA-$bits").digest(message))
            assertTrue(file, verify("SHA${bits}withECDSA", identity.chain.first(), signature))
            assertTrue(
                "an EC key transports nothing",
                failure { keys.decryptKeyTransport(EC_ALIAS, SmimeKeyTransport.PKCS1V15, ByteArray(256)) }
                    is SmimeKeysException.Unsupported,
            )
            keys.deleteKey(EC_ALIAS)
        }
    }

    @Test
    fun keyTransportPerApiLevel() {
        val alice = identity(ALICE)
        import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, alice)
        val contentKey = ByteArray(32) { (it * 7 + 1).toByte() }
        for (padding in SmimeKeyTransport.entries) {
            val wrapped = encrypt(alice.chain.first(), padding, contentKey)
            val corrupted = wrapped.copyOf().also { it[it.size / 2] = (it[it.size / 2] + 1).toByte() }
            val bad = listOf(corrupted, wrapped.copyOf(wrapped.size - 1))
            val outcome = runCatching { keys.decryptKeyTransport(RSA_ALIAS, padding, wrapped) }
            val error = outcome.exceptionOrNull()
            if (padding == SmimeKeyTransport.OAEP_SHA256 && error is SmimeKeysException.Unsupported) {
                // Allowed only on a level not measured to work; then every OAEP-SHA-256 call says so.
                val level = Build.VERSION.SDK_INT
                assertFalse("OAEP-SHA-256 was measured to work on API $level", level in OAEP_SHA256_MEASURED_WORKING)
                for (input in bad) {
                    val e = failure { keys.decryptKeyTransport(RSA_ALIAS, padding, input) }
                    assertTrue("$padding gave $e", e is SmimeKeysException.Unsupported)
                }
                continue
            }
            // Anything but the right content key (a wrong plaintext, another error, a crash) fails here.
            assertNull("$padding threw $error", error)
            assertArrayEquals("$padding", contentKey, outcome.getOrThrow())
            for (input in bad) {
                val e = failure { keys.decryptKeyTransport(RSA_ALIAS, padding, input) }
                assertEquals("$padding", GuardedSmimeKeys.DECRYPT, (e as SmimeKeysException.Failed).reason)
            }
        }
    }

    @Test
    fun theChainIsCheckedWithoutTheNetwork() {
        val previous = StrictMode.getThreadPolicy()
        StrictMode.setThreadPolicy(
            StrictMode.ThreadPolicy
                .Builder()
                .detectNetwork()
                .penaltyDeath()
                .build(),
        )
        try {
            val alice = listOf(certificate("alice.der").encoded)
            val signing = SmimeChainUsage.SIGNING
            assertEquals(SmimeChainStatus.TRUSTED, keys.validateChain(alice, IN_2030, signing))
            assertEquals(SmimeChainStatus.EXPIRED, keys.validateChain(alice, IN_2037, signing))
            assertEquals(SmimeChainStatus.NOT_YET_VALID, keys.validateChain(alice, IN_2025, signing))
            assertEquals(SmimeChainStatus.FAILED, keys.validateChain(listOf(ByteArray(64) { 0x30 }), IN_2030, signing))
            // The platform's own anchors (system and user CAs) don't include the fixtures' test CA.
            val system = GuardedSmimeKeys(entries, PlatformCertValidator())
            val withCa = listOf(certificate("carol.der").encoded, ca.encoded)
            assertEquals(SmimeChainStatus.UNTRUSTED, system.validateChain(withCa, IN_2030, signing))
            assertEquals(SmimeChainStatus.UNTRUSTED, system.validateChain(withCa, IN_2037, signing))
        } finally {
            StrictMode.setThreadPolicy(previous)
        }
    }

    private fun verify(
        algorithm: String,
        certificate: X509Certificate,
        signature: ByteArray,
    ): Boolean =
        Signature.getInstance(algorithm).run {
            initVerify(certificate.publicKey)
            update(message)
            verify(signature)
        }

    private fun encrypt(
        certificate: X509Certificate,
        padding: SmimeKeyTransport,
        contentKey: ByteArray,
    ): ByteArray {
        val (transformation, spec) =
            when (padding) {
                SmimeKeyTransport.PKCS1V15 -> "RSA/ECB/PKCS1Padding" to null
                SmimeKeyTransport.OAEP_SHA1 ->
                    "RSA/ECB/OAEPPadding" to
                        OAEPParameterSpec("SHA-1", "MGF1", MGF1ParameterSpec.SHA1, PSource.PSpecified.DEFAULT)
                SmimeKeyTransport.OAEP_SHA256 ->
                    "RSA/ECB/OAEPPadding" to
                        OAEPParameterSpec("SHA-256", "MGF1", MGF1ParameterSpec.SHA256, PSource.PSpecified.DEFAULT)
            }
        val cipher = Cipher.getInstance(transformation)
        if (spec ==
            null
        ) {
            cipher.init(Cipher.ENCRYPT_MODE, certificate.publicKey)
        } else {
            cipher.init(Cipher.ENCRYPT_MODE, certificate.publicKey, spec)
        }
        return cipher.doFinal(contentKey)
    }

    companion object {
        private val PASSWORD = "fixture-password".toCharArray()
        private const val ALICE = "alice-3des.p12"
        private const val CAROL = "carol-p256.p12"
        private const val DAVE = "dave-p384.p12"
        private const val MIA = "chain-mia.p12"

        /** Account 999001: no real account's aliases start with it. */
        private const val TEST_PREFIX = "mailcrane-smime-999001-"
        private const val RSA_ALIAS = TEST_PREFIX + "3B23F02D431015F17BF83715FB993F54144FFE15AD1D7EB07F73BD9E22978F17"
        private const val EC_ALIAS = TEST_PREFIX + "4182DDBEB8F87DC8CDD865A4CF2B43DA0FD30AE6C3EB3E4E8E7F534A04311609"

        /**
         * API levels where a device run measured OAEP-SHA-256 decrypting (ADR 0015's table): there it must work. On
         * any other level the test takes either the right content key or `Unsupported`, nothing else. API 34: #2422.
         */
        private val OAEP_SHA256_MEASURED_WORKING = setOf(34)

        private const val IN_2025 = 1_750_000_000L
        private const val IN_2030 = 1_900_000_000L
        private const val IN_2037 = 2_130_000_000L
    }
}
