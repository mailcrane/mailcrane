package app.mailcrane.security

import android.app.Application
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.UserNotAuthenticatedException
import app.mailcrane.core.SmimeChainStatus
import app.mailcrane.core.SmimeChainUsage
import app.mailcrane.core.SmimeKeyAlgorithm
import app.mailcrane.core.SmimeKeyTransport
import app.mailcrane.core.SmimeKeysException
import app.mailcrane.core.SmimeSignatureAlgorithm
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
import java.io.File
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.KeyStoreException
import java.security.MessageDigest
import java.security.PrivateKey
import java.security.PublicKey
import java.security.Signature
import java.security.UnrecoverableKeyException
import java.security.cert.TrustAnchor
import java.security.cert.X509Certificate
import java.security.spec.MGF1ParameterSpec
import java.security.spec.PKCS8EncodedKeySpec
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger
import javax.crypto.Cipher
import javax.crypto.spec.OAEPParameterSpec
import javax.crypto.spec.PSource

/**
 * #666: [GuardedSmimeKeys] over software keys from the S/MIME fixtures (`tests/fixtures/smime`), and
 * [PlatformCertValidator] with the fixtures' test CA as its only anchor. The oracle is plain JCE with the
 * certificate's public key: a signature must verify as `SHA256withRSA` (so the DigestInfo prefix is right), and a
 * content key the test encrypts must come back. AndroidKeyStore itself is in `KeystoreSmimeKeysDeviceTest`.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the app's own loads the native core, which unit tests don't have.
@Config(sdk = [35], application = Application::class)
class GuardedSmimeKeysTest {
    /** Software keys by alias, counting every lookup. */
    private class FakeEntries : SmimeKeyEntries {
        val keys = ConcurrentHashMap<String, PrivateKey>()

        /** The public key stored with each key, the chain's leaf's; a test may replace or remove it. */
        val publicKeys = ConcurrentHashMap<String, PublicKey>()

        /** The chain each key was imported with, leaf first, as given. */
        val chains = ConcurrentHashMap<String, List<X509Certificate>>()
        val loads = AtomicInteger()

        /** Thrown from [load] while set. */
        @Volatile var loadThrows: Exception? = null

        /**
         * While set, [load] throws [KeyPermanentlyInvalidatedException] (the Keystore's `getKey` with an invalidation
         * cause); [contains] still answers.
         */
        @Volatile var invalidatedAtLoad = false

        /**
         * While set, [load] still gives the key and starting a signature with it throws
         * [KeyPermanentlyInvalidatedException]: what AndroidKeyStore usually does for an invalidated key.
         */
        @Volatile var invalidatedAtInit = false

        /** Signing operations started ([Signature.initSign] passed) and finished ([Signature.sign] returned). */
        val started = AtomicInteger()
        val finished = AtomicInteger()

        /** Imports running now, and whether two ever ran at once. */
        val inImport = AtomicInteger()

        @Volatile var overlap = false

        /** What [import] was handed, copied before the caller zeroes it. */
        var imported: ByteArray? = null

        override fun import(
            alias: String,
            algorithm: SmimeKeyAlgorithm,
            pkcs8: ByteArray,
            chain: List<X509Certificate>,
        ) {
            imported = pkcs8.copyOf()
            overlap = overlap || inImport.getAndIncrement() > 0
            Thread.sleep(IMPORT_PAUSE_MS)
            inImport.decrementAndGet()
            val name = if (algorithm == SmimeKeyAlgorithm.RSA) "RSA" else "EC"
            keys[alias] = KeyFactory.getInstance(name).generatePrivate(PKCS8EncodedKeySpec(pkcs8))
            publicKeys[alias] = chain.first().publicKey
            chains[alias] = chain
        }

        override fun load(alias: String): PrivateKey? {
            loads.incrementAndGet()
            loadThrows?.let { throw it }
            if (invalidatedAtLoad && keys.containsKey(alias)) throw KeyPermanentlyInvalidatedException()
            return keys[alias]
        }

        override fun contains(alias: String): Boolean {
            loads.incrementAndGet()
            loadThrows?.let { throw it }
            return keys.containsKey(alias)
        }

        override fun publicKey(alias: String): PublicKey? = publicKeys[alias]

        override fun certificateChain(alias: String): List<X509Certificate>? {
            loadThrows?.let { throw it }
            return chains[alias]
        }

        override fun delete(alias: String) {
            keys.remove(alias)
            publicKeys.remove(alias)
            chains.remove(alias)
        }

        override fun aliases(): List<String> = keys.keys.toList()

        override fun hardwareBacked(alias: String): Boolean = false
    }

    /**
     * A JCA [Signature] over the platform's own, counting each operation started and finished, and throwing
     * [KeyPermanentlyInvalidatedException] from `initSign` while [FakeEntries.invalidatedAtInit] is set.
     */
    private class CountingSignature(
        algorithm: String,
        private val fake: FakeEntries,
    ) : Signature(algorithm) {
        private val real = Signature.getInstance(algorithm)

        override fun engineInitVerify(publicKey: PublicKey) = real.initVerify(publicKey)

        override fun engineInitSign(privateKey: PrivateKey) {
            if (fake.invalidatedAtInit) throw KeyPermanentlyInvalidatedException()
            real.initSign(privateKey)
            fake.started.incrementAndGet()
        }

        override fun engineUpdate(b: Byte) = real.update(b)

        override fun engineUpdate(
            b: ByteArray,
            off: Int,
            len: Int,
        ) = real.update(b, off, len)

        override fun engineSign(): ByteArray = real.sign().also { fake.finished.incrementAndGet() }

        override fun engineVerify(sigBytes: ByteArray): Boolean = real.verify(sigBytes)

        @Deprecated("Unused: no parameters are set.")
        override fun engineSetParameter(
            param: String,
            value: Any,
        ) = Unit

        @Deprecated("Unused: no parameters are read.")
        override fun engineGetParameter(param: String): Any? = null
    }

    private class Identity(
        val key: PrivateKey,
        val chain: List<X509Certificate>,
    )

    private fun identity(name: String): Identity {
        val store = KeyStore.getInstance("PKCS12")
        File(FIXTURES, name).inputStream().use { store.load(it, PASSWORD) }
        val alias = store.aliases().toList().first { store.isKeyEntry(it) }
        val key = store.getKey(alias, PASSWORD) as PrivateKey
        return Identity(key, store.getCertificateChain(alias).map { it as X509Certificate })
    }

    private fun der(name: String): ByteArray = File(FIXTURES, name).readBytes()

    private val fake = FakeEntries()
    private val ca = certificate("ca.der")
    private val validator = PlatformCertValidator({ emptySet() }, listOf(ca))
    private val keys =
        GuardedSmimeKeys(
            fake,
            validator,
            isMainThread = { false },
            newSignature = { CountingSignature(it, fake) },
        )

    private fun certificate(name: String): X509Certificate =
        java.security.cert.CertificateFactory
            .getInstance("X.509")
            .generateCertificate(der(name).inputStream()) as X509Certificate

    private fun import(
        alias: String,
        algorithm: SmimeKeyAlgorithm,
        identity: Identity,
    ) = keys.importPrivateKey(alias, algorithm, identity.key.encoded, identity.chain.map { it.encoded })

    private fun failure(block: () -> Unit): SmimeKeysException {
        try {
            block()
        } catch (e: SmimeKeysException) {
            assertNull("no cause is chained", e.cause)
            return e
        }
        fail("expected a SmimeKeysException")
        throw IllegalStateException()
    }

    private fun reason(block: () -> Unit): String = (failure(block) as SmimeKeysException.Failed).reason

    @Test
    fun importZeroesTheKeyBytesAndKeepsTheChain() {
        val alice = identity(ALICE)
        val pkcs8 = alice.key.encoded
        keys.importPrivateKey(RSA_ALIAS, SmimeKeyAlgorithm.RSA, pkcs8, alice.chain.map { it.encoded })
        assertTrue("zeroed once stored", pkcs8.all { it == 0.toByte() })
        assertArrayEquals(alice.key.encoded, fake.imported)
        assertTrue(keys.hasKey(RSA_ALIAS))
        assertFalse(keys.hasKey("$RSA_ALIAS-other"))
    }

    @Test
    fun twoThreadsImportingOneAliasMakeOneEntry() {
        val alice = identity(ALICE)
        val threads = List(2) { Thread { import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, alice) } }
        threads.forEach { it.start() }
        threads.forEach { it.join() }
        assertFalse("imports never overlap (the creation lock)", fake.overlap)
        assertEquals(listOf(RSA_ALIAS), keys.aliases())
    }

    @Test
    fun aBadImportIsRefusedAndStillZeroed() {
        val alice = identity(ALICE)
        for ((alias, chain) in listOf(
            RSA_ALIAS to emptyList(),
            RSA_ALIAS to listOf(byteArrayOf(1, 2, 3)),
            "mailcrane_secrets_v1" to alice.chain.map { it.encoded },
        )) {
            val pkcs8 = alice.key.encoded
            assertEquals(
                GuardedSmimeKeys.IMPORT,
                reason { keys.importPrivateKey(alias, SmimeKeyAlgorithm.RSA, pkcs8, chain) },
            )
            assertTrue(pkcs8.all { it == 0.toByte() })
        }
        assertTrue(fake.keys.isEmpty())
    }

    @Test
    fun rsaSignaturesVerifyWithTheCertificate() {
        val alice = identity(ALICE)
        import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, alice)
        val message = "signed content".toByteArray()
        for ((algorithm, names) in mapOf(
            SmimeSignatureAlgorithm.RSA_PKCS1_SHA256 to ("SHA-256" to "SHA256withRSA"),
            SmimeSignatureAlgorithm.RSA_PKCS1_SHA384 to ("SHA-384" to "SHA384withRSA"),
            SmimeSignatureAlgorithm.RSA_PKCS1_SHA512 to ("SHA-512" to "SHA512withRSA"),
        )) {
            val digest = MessageDigest.getInstance(names.first).digest(message)
            val signature = keys.sign(RSA_ALIAS, algorithm, digest)
            val verifier = Signature.getInstance(names.second).apply { initVerify(alice.chain.first()) }
            verifier.update(message)
            assertTrue("$algorithm verifies", verifier.verify(signature))
        }
    }

    @Test
    fun ecdsaSignaturesVerifyWithTheCertificate() {
        val message = "signed content".toByteArray()
        for ((file, keyAlgorithm, algorithm) in listOf(
            Triple(CAROL, SmimeKeyAlgorithm.ECDSA_P256, SmimeSignatureAlgorithm.ECDSA_SHA256),
            Triple(DAVE, SmimeKeyAlgorithm.ECDSA_P384, SmimeSignatureAlgorithm.ECDSA_SHA384),
        )) {
            val identity = identity(file)
            import(EC_ALIAS, keyAlgorithm, identity)
            val bits = if (algorithm == SmimeSignatureAlgorithm.ECDSA_SHA256) "256" else "384"
            val digest = MessageDigest.getInstance("SHA-$bits").digest(message)
            val signature = keys.sign(EC_ALIAS, algorithm, digest)
            val verifier = Signature.getInstance("SHA${bits}withECDSA").apply { initVerify(identity.chain.first()) }
            verifier.update(message)
            assertTrue("$file verifies", verifier.verify(signature))
        }
    }

    @Test
    fun theDigestInfoPrefixesAreRfc8017s() {
        // RFC 8017, 9.2, note 1, written out here rather than derived, so a typo in either shows.
        val expected =
            mapOf(
                SmimeSignatureAlgorithm.RSA_PKCS1_SHA256 to "3031300d060960864801650304020105000420",
                SmimeSignatureAlgorithm.RSA_PKCS1_SHA384 to "3041300d060960864801650304020205000430",
                SmimeSignatureAlgorithm.RSA_PKCS1_SHA512 to "3051300d060960864801650304020305000440",
                SmimeSignatureAlgorithm.ECDSA_SHA256 to "",
                SmimeSignatureAlgorithm.ECDSA_SHA384 to "",
            )
        for ((algorithm, hex) in expected) {
            val prefix = GuardedSmimeKeys.digestInfoPrefix(algorithm)
            assertEquals(hex, prefix.joinToString("") { "%02x".format(it) })
        }
    }

    @Test
    fun aWrongDigestLengthNeverTouchesTheKey() {
        import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, identity(ALICE))
        val before = fake.loads.get()
        for (algorithm in SmimeSignatureAlgorithm.entries) {
            for (size in listOf(0, 20, GuardedSmimeKeys.digestLength(algorithm) + 1)) {
                assertEquals(
                    GuardedSmimeKeys.DIGEST_LENGTH,
                    reason { keys.sign(RSA_ALIAS, algorithm, ByteArray(size)) },
                )
            }
        }
        assertEquals(before, fake.loads.get())
    }

    @Test
    fun aKeyOfTheOtherKindIsUnsupported() {
        import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, identity(ALICE))
        import(EC_ALIAS, SmimeKeyAlgorithm.ECDSA_P256, identity(CAROL))
        assertTrue(
            failure {
                keys.sign(RSA_ALIAS, SmimeSignatureAlgorithm.ECDSA_SHA256, ByteArray(32))
            } is SmimeKeysException.Unsupported,
        )
        assertTrue(
            failure {
                keys.sign(EC_ALIAS, SmimeSignatureAlgorithm.RSA_PKCS1_SHA256, ByteArray(32))
            } is SmimeKeysException.Unsupported,
        )
        assertTrue(
            failure { keys.decryptKeyTransport(EC_ALIAS, SmimeKeyTransport.PKCS1V15, ByteArray(256)) }
                is SmimeKeysException.Unsupported,
        )
    }

    /**
     * #2430: the chain stored at import comes back leaf first, as imported, without loading the key; a missing alias
     * is [SmimeKeysException.AliasMissing], and a store that can't answer is the keystore code.
     */
    @Test
    fun theStoredChainComesBackAsImportedWithoutTheKey() {
        val mia = identity(MIA)
        assertEquals("leaf, inter-a, root", 3, mia.chain.size)
        import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, mia)
        val before = fake.loads.get()
        val chain = keys.certificateChain(RSA_ALIAS)
        assertEquals(mia.chain.size, chain.size)
        mia.chain.zip(chain).forEach { (want, got) -> assertArrayEquals(want.encoded, got) }
        assertEquals("never the private key", before, fake.loads.get())
        assertTrue(failure { keys.certificateChain(EC_ALIAS) } is SmimeKeysException.AliasMissing)
        fake.loadThrows = KeyStoreException()
        assertEquals(GuardedSmimeKeys.KEYSTORE, reason { keys.certificateChain(RSA_ALIAS) })
        fake.loadThrows = null
        keys.deleteKey(RSA_ALIAS)
        assertTrue(failure { keys.certificateChain(RSA_ALIAS) } is SmimeKeysException.AliasMissing)
    }

    @Test
    fun aMissingAliasIsAliasMissing() {
        assertTrue(
            failure {
                keys.sign(RSA_ALIAS, SmimeSignatureAlgorithm.RSA_PKCS1_SHA256, ByteArray(32))
            } is SmimeKeysException.AliasMissing,
        )
        assertTrue(
            failure { keys.decryptKeyTransport(RSA_ALIAS, SmimeKeyTransport.PKCS1V15, ByteArray(256)) }
                is SmimeKeysException.AliasMissing,
        )
        keys.deleteKey(RSA_ALIAS)
    }

    @Test
    fun anInvalidatedKeyIsStoredButNotUsable() {
        import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, identity(ALICE))
        import(EC_ALIAS, SmimeKeyAlgorithm.ECDSA_P256, identity(CAROL))
        for (alias in listOf(RSA_ALIAS, EC_ALIAS)) {
            assertTrue(alias, keys.hasKey(alias))
            assertTrue(alias, keys.keyUsable(alias))
        }
        // Reported when a signature starts (the usual AndroidKeyStore way), then from getKey itself.
        for (at in listOf("init", "load")) {
            fake.invalidatedAtInit = at == "init"
            fake.invalidatedAtLoad = at == "load"
            for (alias in listOf(RSA_ALIAS, EC_ALIAS)) {
                assertTrue("$at $alias", keys.hasKey(alias))
                assertFalse("$at $alias", keys.keyUsable(alias))
            }
            assertTrue(
                at,
                failure {
                    keys.sign(RSA_ALIAS, SmimeSignatureAlgorithm.RSA_PKCS1_SHA256, ByteArray(32))
                } is SmimeKeysException.Invalidated,
            )
        }
        fake.invalidatedAtInit = false
        fake.invalidatedAtLoad = false
        // Every operation the probe and sign started was finished: none is left holding a Keystore slot.
        assertTrue(fake.started.get() > 0)
        assertEquals(fake.started.get(), fake.finished.get())
        // Missing: false and false.
        fake.delete(EC_ALIAS)
        assertFalse(keys.hasKey(EC_ALIAS))
        assertFalse(keys.keyUsable(EC_ALIAS))
        // A store that can't answer is an error, not "unusable".
        fake.loadThrows = UnrecoverableKeyException("secret text")
        assertEquals(GuardedSmimeKeys.KEYSTORE, reason { keys.keyUsable(RSA_ALIAS) })
    }

    @Test
    fun keyTransportRecoversTheContentKey() {
        val alice = identity(ALICE)
        import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, alice)
        val contentKey = ByteArray(32) { (it * 7 + 1).toByte() }
        for (padding in SmimeKeyTransport.entries) {
            val wrapped = encrypt(alice.chain.first(), padding, contentKey)
            assertArrayEquals("$padding", contentKey, keys.decryptKeyTransport(RSA_ALIAS, padding, wrapped))
        }
    }

    @Test
    fun everyDecryptFailureIsTheOneCode() {
        val alice = identity(ALICE)
        import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, alice)
        for (padding in SmimeKeyTransport.entries) {
            val wrapped = encrypt(alice.chain.first(), padding, ByteArray(32) { 5 })
            val corrupted = wrapped.copyOf().also { it[it.size / 2] = (it[it.size / 2] + 1).toByte() }
            for (bad in listOf(corrupted, wrapped.copyOf(wrapped.size - 1), ByteArray(0), wrapped + byteArrayOf(0))) {
                assertEquals(
                    "$padding",
                    GuardedSmimeKeys.DECRYPT,
                    reason { keys.decryptKeyTransport(RSA_ALIAS, padding, bad) },
                )
            }
        }
        // The same wrapped key under another padding: decrypt too, not Unsupported.
        val pkcs1 = encrypt(alice.chain.first(), SmimeKeyTransport.PKCS1V15, ByteArray(32) { 5 })
        assertEquals(
            GuardedSmimeKeys.DECRYPT,
            reason {
                keys.decryptKeyTransport(RSA_ALIAS, SmimeKeyTransport.OAEP_SHA1, pkcs1)
            },
        )
    }

    /**
     * A device that takes OAEP-SHA-256 at init but can't do MGF1-SHA-256 fails every such decrypt. The probe tells that
     * apart from a bad ciphertext: here it is encrypted to another RSA key, so it never opens, as on such a device.
     */
    @Test
    fun anOaepSha256FailureIsUnsupportedWhenTheProbeFails() {
        val alice = identity(ALICE)
        import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, alice)
        fake.publicKeys[RSA_ALIAS] =
            KeyPairGenerator
                .getInstance("RSA")
                .apply { initialize(2048) }
                .generateKeyPair()
                .public
        for (padding in SmimeKeyTransport.entries) {
            val wrapped = encrypt(alice.chain.first(), padding, ByteArray(32) { 5 })
            val corrupted = wrapped.copyOf().also { it[it.size / 2] = (it[it.size / 2] + 1).toByte() }
            val e = failure { keys.decryptKeyTransport(RSA_ALIAS, padding, corrupted) }
            if (padding == SmimeKeyTransport.OAEP_SHA256) {
                assertTrue("$padding gave $e", e is SmimeKeysException.Unsupported)
            } else {
                // Only OAEP-SHA-256 is probed: the others' failures stay the one code.
                assertEquals("$padding", GuardedSmimeKeys.DECRYPT, (e as SmimeKeysException.Failed).reason)
            }
        }
    }

    /** A working decrypt never runs the probe, so a broken probe doesn't touch it. */
    @Test
    fun aWorkingOaepSha256DecryptIsNotProbed() {
        val alice = identity(ALICE)
        import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, alice)
        fake.publicKeys.remove(RSA_ALIAS)
        val contentKey = ByteArray(32) { (it * 3 + 2).toByte() }
        val wrapped = encrypt(alice.chain.first(), SmimeKeyTransport.OAEP_SHA256, contentKey)
        assertArrayEquals(contentKey, keys.decryptKeyTransport(RSA_ALIAS, SmimeKeyTransport.OAEP_SHA256, wrapped))
    }

    /** With no certificate to probe with, an OAEP-SHA-256 failure is the one decrypt code, not a capability claim. */
    @Test
    fun withNoCertificateAnOaepSha256FailureIsTheOneCode() {
        val alice = identity(ALICE)
        import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, alice)
        fake.publicKeys.remove(RSA_ALIAS)
        val wrapped = encrypt(alice.chain.first(), SmimeKeyTransport.OAEP_SHA256, ByteArray(32) { 5 })
        assertEquals(
            GuardedSmimeKeys.DECRYPT,
            reason { keys.decryptKeyTransport(RSA_ALIAS, SmimeKeyTransport.OAEP_SHA256, wrapped.copyOf(10)) },
        )
    }

    @Test
    fun exceptionsAreMappedByClassWithNoText() {
        import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, identity(ALICE))
        val digest = ByteArray(32)
        val cases =
            listOf<Pair<Exception, (SmimeKeysException) -> Boolean>>(
                KeyPermanentlyInvalidatedException("secret text") to { it is SmimeKeysException.Invalidated },
                UserNotAuthenticatedException("secret text") to { it is SmimeKeysException.AuthenticationRequired },
                UnrecoverableKeyException(
                    "secret text",
                ) to { (it as? SmimeKeysException.Failed)?.reason == "keystore" },
                KeyStoreException("secret text") to { (it as? SmimeKeysException.Failed)?.reason == "keystore" },
                IllegalStateException("secret text") to { (it as? SmimeKeysException.Failed)?.reason == "sign" },
            )
        for ((thrown, expected) in cases) {
            fake.loadThrows = thrown
            val e = failure { keys.sign(RSA_ALIAS, SmimeSignatureAlgorithm.RSA_PKCS1_SHA256, digest) }
            assertTrue("${thrown.javaClass.simpleName} gave ${e.javaClass.simpleName}", expected(e))
            assertFalse(e.message.orEmpty().contains("secret"))
        }
        fake.loadThrows = IllegalStateException("secret text")
        assertEquals(
            GuardedSmimeKeys.DECRYPT,
            reason {
                keys.decryptKeyTransport(RSA_ALIAS, SmimeKeyTransport.PKCS1V15, ByteArray(256))
            },
        )
        // A failed lookup is an error, never "no key": the core would import over a key it couldn't see.
        assertEquals(GuardedSmimeKeys.KEYSTORE, reason { keys.hasKey(RSA_ALIAS) })
        assertFalse(keys.hardwareBacked(RSA_ALIAS))
    }

    @Test
    fun onlyOurAliasesAreListed() {
        val alice = identity(ALICE)
        import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, alice)
        for (other in listOf(
            "mailcrane_secrets_v1",
            "mailcrane_at_rest_v1",
            "mailcrane-smimex",
            "x-mailcrane-smime-1",
        )) {
            fake.keys[other] = alice.key
        }
        assertEquals(listOf(RSA_ALIAS), keys.aliases())
        keys.deleteKey(RSA_ALIAS)
        keys.deleteKey(RSA_ALIAS)
        assertEquals(emptyList<String>(), keys.aliases())
        assertEquals(4, fake.keys.size)
    }

    @Test
    fun theMainThreadIsRefused() {
        import(RSA_ALIAS, SmimeKeyAlgorithm.RSA, identity(ALICE))
        val main = GuardedSmimeKeys(fake, validator, isMainThread = { true })
        val before = fake.loads.get()
        assertEquals(
            GuardedSmimeKeys.MAIN_THREAD,
            reason {
                main.sign(RSA_ALIAS, SmimeSignatureAlgorithm.RSA_PKCS1_SHA256, ByteArray(32))
            },
        )
        assertEquals(
            GuardedSmimeKeys.MAIN_THREAD,
            reason {
                main.decryptKeyTransport(RSA_ALIAS, SmimeKeyTransport.PKCS1V15, ByteArray(1))
            },
        )
        assertEquals(GuardedSmimeKeys.MAIN_THREAD, reason { main.aliases() })
        assertEquals(GuardedSmimeKeys.MAIN_THREAD, reason { main.deleteKey(RSA_ALIAS) })
        val pkcs8 = identity(ALICE).key.encoded
        assertEquals(
            GuardedSmimeKeys.MAIN_THREAD,
            reason {
                main.importPrivateKey(RSA_ALIAS, SmimeKeyAlgorithm.RSA, pkcs8, emptyList())
            },
        )
        assertTrue(pkcs8.all { it == 0.toByte() })
        assertEquals(GuardedSmimeKeys.MAIN_THREAD, reason { main.hasKey(RSA_ALIAS) })
        assertEquals(GuardedSmimeKeys.MAIN_THREAD, reason { main.keyUsable(RSA_ALIAS) })
        assertEquals(
            SmimeChainStatus.FAILED,
            main.validateChain(listOf(der("alice.der")), IN_2030, SmimeChainUsage.SIGNING),
        )
        assertEquals(before, fake.loads.get())
    }

    @Test
    fun theChainIsCheckedAtTheGivenTime() {
        val chain = listOf(der("alice.der"))
        val usage = SmimeChainUsage.SIGNING
        assertEquals(SmimeChainStatus.TRUSTED, keys.validateChain(chain, IN_2030, usage))
        assertEquals(SmimeChainStatus.TRUSTED, keys.validateChain(chain, IN_2030, SmimeChainUsage.ENCRYPTION))
        // Unordered, with extras: the CA itself and an unrelated certificate.
        val messy = listOf(der("alice.der"), der("dave.der"), der("ca.der"))
        assertEquals(SmimeChainStatus.TRUSTED, keys.validateChain(messy, IN_2030, usage))
        assertEquals(SmimeChainStatus.EXPIRED, keys.validateChain(chain, IN_2037, usage))
        assertEquals(SmimeChainStatus.NOT_YET_VALID, keys.validateChain(chain, IN_2025, usage))
    }

    @Test
    fun anUnknownRootIsUntrustedAtAnyTime() {
        // The only anchor is alice herself, which issued nothing.
        val stranger =
            GuardedSmimeKeys(
                fake,
                PlatformCertValidator({
                    setOf(TrustAnchor(certificate("alice.der"), null))
                }, emptyList()),
                { false },
            )
        for (at in listOf(IN_2025, IN_2030, IN_2037)) {
            assertEquals(
                SmimeChainStatus.UNTRUSTED,
                stranger.validateChain(listOf(der("carol.der"), der("ca.der")), at, SmimeChainUsage.SIGNING),
            )
        }
    }

    @Test
    fun garbageIsFailedNeverThrown() {
        val usage = SmimeChainUsage.SIGNING
        val alice = der("alice.der")
        for (chain in listOf(
            emptyList(),
            listOf(byteArrayOf(0x30, 0x03, 1, 2, 3)),
            listOf(alice, ByteArray(10)),
            listOf(alice.copyOf(alice.size / 2)),
            List(17) { alice },
        )) {
            assertEquals(SmimeChainStatus.FAILED, keys.validateChain(chain, IN_2030, usage))
        }
        assertEquals(SmimeChainStatus.FAILED, keys.validateChain(listOf(alice), -1, usage))
        assertEquals(SmimeChainStatus.FAILED, keys.validateChain(listOf(alice), Long.MAX_VALUE, usage))
        val broken =
            GuardedSmimeKeys(fake, PlatformCertValidator({ throw KeyStoreException() }, emptyList()), { false })
        assertEquals(SmimeChainStatus.FAILED, broken.validateChain(listOf(alice), IN_2030, usage))
    }

    private fun encrypt(
        certificate: X509Certificate,
        padding: SmimeKeyTransport,
        contentKey: ByteArray,
    ): ByteArray {
        val cipher =
            when (padding) {
                SmimeKeyTransport.PKCS1V15 ->
                    Cipher
                        .getInstance(
                            "RSA/ECB/PKCS1Padding",
                        ).apply { init(Cipher.ENCRYPT_MODE, certificate.publicKey) }
                SmimeKeyTransport.OAEP_SHA1 ->
                    Cipher.getInstance("RSA/ECB/OAEPPadding").apply {
                        init(
                            Cipher.ENCRYPT_MODE,
                            certificate.publicKey,
                            OAEPParameterSpec("SHA-1", "MGF1", MGF1ParameterSpec.SHA1, PSource.PSpecified.DEFAULT),
                        )
                    }
                SmimeKeyTransport.OAEP_SHA256 ->
                    Cipher.getInstance("RSA/ECB/OAEPPadding").apply {
                        init(
                            Cipher.ENCRYPT_MODE,
                            certificate.publicKey,
                            OAEPParameterSpec("SHA-256", "MGF1", MGF1ParameterSpec.SHA256, PSource.PSpecified.DEFAULT),
                        )
                    }
            }
        return cipher.doFinal(contentKey)
    }

    companion object {
        /** The repository's S/MIME fixtures, from `android/app` (the unit tests' working directory). */
        private val FIXTURES = File("../../tests/fixtures/smime")
        private val PASSWORD = "fixture-password".toCharArray()
        private const val ALICE = "alice-pbes2-aes.p12"
        private const val CAROL = "carol-p256.p12"
        private const val MIA = "chain/mia.p12"
        private const val DAVE = "dave-p384.p12"
        private const val IMPORT_PAUSE_MS = 50L
        private const val ALIAS_START = "mailcrane-smime-1-"
        private const val RSA_ALIAS = ALIAS_START + "3B23F02D431015F17BF83715FB993F54144FFE15AD1D7EB07F73BD9E22978F17"
        private const val EC_ALIAS = ALIAS_START + "4182DDBEB8F87DC8CDD865A4CF2B43DA0FD30AE6C3EB3E4E8E7F534A04311609"
        private const val IN_2025 = 1_750_000_000L
        private const val IN_2030 = 1_900_000_000L
        private const val IN_2037 = 2_130_000_000L
    }
}
