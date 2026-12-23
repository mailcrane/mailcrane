package app.mailcrane.security

import android.os.Looper
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.UserNotAuthenticatedException
import app.mailcrane.core.PlatformSmimeKeys
import app.mailcrane.core.SmimeChainStatus
import app.mailcrane.core.SmimeChainUsage
import app.mailcrane.core.SmimeKeyAlgorithm
import app.mailcrane.core.SmimeKeyTransport
import app.mailcrane.core.SmimeKeysException
import app.mailcrane.core.SmimeSignatureAlgorithm
import java.io.ByteArrayInputStream
import java.security.KeyStoreException
import java.security.PrivateKey
import java.security.PublicKey
import java.security.SecureRandom
import java.security.Signature
import java.security.UnrecoverableKeyException
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.security.spec.MGF1ParameterSpec
import javax.crypto.Cipher
import javax.crypto.spec.OAEPParameterSpec
import javax.crypto.spec.PSource

/**
 * The core's [PlatformSmimeKeys] (#666): S/MIME signing and key transport with the private keys in [keys], and the
 * PKIX check of [validator].
 *
 * Every failure is a [SmimeKeysException], mapped by the exception's class alone: never its message, with no cause
 * chained, and with a `Failed` reason from the short list the core knows (`sign`, `decrypt`, `keystore`, `import`,
 * `MainThread`). Every failure to decrypt is the one `Failed("decrypt")`, so a padding error looks like any other.
 * Nothing here logs.
 *
 * Every call refuses to run on the main thread; the core calls it from its own threads. It never shows UI. It's safe
 * to call from several threads at once: nothing but the import lock is shared.
 */
class GuardedSmimeKeys(
    private val keys: SmimeKeyEntries,
    private val validator: PlatformCertValidator,
    private val isMainThread: () -> Boolean = { Looper.getMainLooper().isCurrentThread },
    /**
     * A [Signature] for a JCA name (`NONEwithRSA`, `NONEwithECDSA`). AndroidKeyStore reports a permanently invalidated
     * key at its `initSign` ([KeyPermanentlyInvalidatedException]); `getKey` usually still returns it. A test
     * replaces it to model that, and to count the operations started and finished.
     */
    private val newSignature: (String) -> Signature = { Signature.getInstance(it) },
) : PlatformSmimeKeys {
    override fun importPrivateKey(
        alias: String,
        algorithm: SmimeKeyAlgorithm,
        pkcs8: ByteArray,
        chain: List<ByteArray>,
    ): Unit =
        try {
            guard(IMPORT) {
                if (!alias.startsWith(ALIAS_PREFIX) || chain.isEmpty()) throw SmimeKeysException.Failed(IMPORT)
                val factory = CertificateFactory.getInstance("X.509")
                val certificates =
                    chain.map { der ->
                        factory.generateCertificate(ByteArrayInputStream(der)) as? X509Certificate
                            ?: throw SmimeKeysException.Failed(IMPORT)
                    }
                // Under the lock delete takes, so a delete never lands half-way through an import.
                synchronized(LOCK) { keys.import(alias, algorithm, pkcs8, certificates) }
            }
        } finally {
            pkcs8.fill(0)
        }

    override fun deleteKey(alias: String): Unit =
        guard(KEYSTORE) {
            synchronized(LOCK) { keys.delete(alias) }
        }

    override fun aliases(): List<String> = guard(KEYSTORE) { keys.aliases().filter { it.startsWith(ALIAS_PREFIX) } }

    /**
     * Whether an entry is stored under [alias], usable or not. A lookup that fails throws, never answers false: the
     * core imports a `.p12`'s key only on false, and must never replace a key it couldn't see (#666 review).
     */
    override fun hasKey(alias: String): Boolean = guard(KEYSTORE) { keys.contains(alias) }

    /**
     * The chain stored with the key under [alias], leaf first, DER (#2430), so a signed message carries the signer's
     * intermediates. Certificates only: never the private key, so never an unlock prompt. A missing entry is
     * [SmimeKeysException.AliasMissing].
     */
    override fun certificateChain(alias: String): List<ByteArray> =
        guard(KEYSTORE) {
            keys.certificateChain(alias)?.map { it.encoded } ?: throw SmimeKeysException.AliasMissing()
        }

    /**
     * Whether the key under [alias] can be used now (#2452): stored, [SmimeKeyEntries.load] gives it, and it signs.
     * A key the platform has permanently invalidated keeps its alias, so [hasKey] is true for it; this is false.
     * AndroidKeyStore reports the invalidation when an operation starts ([Signature.initSign]), and only sometimes
     * from `getKey`, so both are asked. Every S/MIME key here may sign (`KeystoreSmimeKeys.protection`), so signing
     * fails only for a key that can't be used. A store that can't answer (`UnrecoverableKeyException` without an
     * invalidation cause, a `KeyStoreException`, a busy StrongBox) throws, never answers false.
     *
     * The probe signs an all-zero SHA-256-sized digest and drops the signature: the operation is finished, so it never
     * holds one of the Keystore's few operation slots (#2469 review). Cost: one `getKey` and one signature per call.
     * The core asks only when it chooses an own key (scheme choice, send, the certificate list), never to decrypt,
     * and never caches the answer: a key can be invalidated between two calls.
     */
    override fun keyUsable(alias: String): Boolean =
        guard(KEYSTORE) {
            try {
                val key = if (keys.contains(alias)) keys.load(alias) else null
                if (key == null) {
                    false
                } else {
                    val algorithm =
                        if (key.algorithm == RSA) {
                            SmimeSignatureAlgorithm.RSA_PKCS1_SHA256
                        } else {
                            SmimeSignatureAlgorithm.ECDSA_SHA256
                        }
                    signWith(key, algorithm, ByteArray(digestLength(algorithm))).fill(0)
                    true
                }
            } catch (e: KeyPermanentlyInvalidatedException) {
                false
            }
        }

    override fun hardwareBacked(alias: String): Boolean =
        try {
            guard(KEYSTORE) { keys.hardwareBacked(alias) }
        } catch (e: SmimeKeysException) {
            false
        }

    override fun sign(
        alias: String,
        algorithm: SmimeSignatureAlgorithm,
        digest: ByteArray,
    ): ByteArray =
        guard(SIGN) {
            // Checked before the key is touched.
            if (digest.size != digestLength(algorithm)) throw SmimeKeysException.Failed(DIGEST_LENGTH)
            val key = keys.load(alias) ?: throw SmimeKeysException.AliasMissing()
            if (isRsa(algorithm) != (key.algorithm == RSA)) throw SmimeKeysException.Unsupported()
            signWith(key, algorithm, digest)
        }

    /** Signs [digest] with [key], from start to finish: no operation is left open. */
    private fun signWith(
        key: PrivateKey,
        algorithm: SmimeSignatureAlgorithm,
        digest: ByteArray,
    ): ByteArray {
        val rsa = isRsa(algorithm)
        val signer = newSignature(if (rsa) "NONEwithRSA" else "NONEwithECDSA")
        signer.initSign(key)
        // RSA PKCS #1 v1.5 signs a DigestInfo (RFC 8017, 9.2), which NONEwithRSA doesn't build: the hash's
        // prefix goes before the digest. ECDSA signs the digest itself, giving a DER Ecdsa-Sig-Value.
        if (rsa) signer.update(digestInfoPrefix(algorithm))
        signer.update(digest)
        return signer.sign()
    }

    override fun decryptKeyTransport(
        alias: String,
        padding: SmimeKeyTransport,
        wrapped: ByteArray,
    ): ByteArray =
        guard(DECRYPT) {
            val key = keys.load(alias) ?: throw SmimeKeysException.AliasMissing()
            // An EC key transports nothing: S/MIME's ECDH key agreement isn't this call.
            if (key.algorithm != RSA) throw SmimeKeysException.Unsupported()
            val cipher = initCipher(key, padding)
            try {
                cipher.doFinal(wrapped)
            } catch (e: KeyPermanentlyInvalidatedException) {
                throw e
            } catch (e: UserNotAuthenticatedException) {
                throw e
            } catch (e: Exception) {
                // A platform can take OAEP-SHA-256 at init and still not do MGF1-SHA-256: told apart from a bad
                // ciphertext by the probe, which depends on the key alone, never on [wrapped].
                if (padding == SmimeKeyTransport.OAEP_SHA256 && !oaepSha256Works(alias, key)) {
                    throw SmimeKeysException.Unsupported()
                }
                // Bad padding, a wrong length, a provider error: one code for all (no padding oracle).
                throw SmimeKeysException.Failed(DECRYPT)
            }
        }

    /**
     * Whether [key] decrypts OAEP-SHA-256 (MGF1-SHA-256) on this device: a random value encrypted in software to the
     * public key stored with it must come back. Run only after an OAEP-SHA-256 decrypt failed, so a device that can do
     * it pays nothing. Without a stored certificate there's nothing to probe with, and the answer is yes: the failure
     * is then reported as the one decrypt code, never as a capability it may have.
     */
    private fun oaepSha256Works(
        alias: String,
        key: PrivateKey,
    ): Boolean {
        val certified: PublicKey = keys.publicKey(alias) ?: return true
        val probe = ByteArray(PROBE_BYTES).also { SecureRandom().nextBytes(it) }
        return try {
            val spec = oaep("SHA-256", MGF1ParameterSpec.SHA256)
            val sealed =
                Cipher.getInstance("RSA/ECB/OAEPPadding").run {
                    init(Cipher.ENCRYPT_MODE, certified, spec)
                    doFinal(probe)
                }
            val opened = initCipher(key, SmimeKeyTransport.OAEP_SHA256).doFinal(sealed)
            val same = opened.contentEquals(probe)
            opened.fill(0)
            same
        } catch (e: KeyPermanentlyInvalidatedException) {
            throw e
        } catch (e: UserNotAuthenticatedException) {
            throw e
        } catch (e: Exception) {
            // Unsupported from initCipher, a provider error, bad padding: the key can't do it here.
            false
        } finally {
            probe.fill(0)
        }
    }

    /**
     * A cipher ready to decrypt with [key]. OAEP-SHA-256 means MGF1 with SHA-256 too. Whether the Keystore does it
     * depends on the device, not on a fixed API level (measured: it does on API 34, where the key can't even name
     * MGF1 digests): a platform that refuses it here is `Unsupported`, and one that takes it here but can't do it
     * is caught by [oaepSha256Works]. Never a key decrypted with another MGF1 digest (ADR 0015 amendment).
     */
    private fun initCipher(
        key: PrivateKey,
        padding: SmimeKeyTransport,
    ): Cipher =
        try {
            when (padding) {
                SmimeKeyTransport.PKCS1V15 ->
                    Cipher.getInstance("RSA/ECB/PKCS1Padding").apply { init(Cipher.DECRYPT_MODE, key) }
                SmimeKeyTransport.OAEP_SHA1 ->
                    Cipher.getInstance("RSA/ECB/OAEPPadding").apply {
                        init(Cipher.DECRYPT_MODE, key, oaep("SHA-1", MGF1ParameterSpec.SHA1))
                    }
                SmimeKeyTransport.OAEP_SHA256 ->
                    Cipher.getInstance("RSA/ECB/OAEPPadding").apply {
                        init(Cipher.DECRYPT_MODE, key, oaep("SHA-256", MGF1ParameterSpec.SHA256))
                    }
            }
        } catch (e: KeyPermanentlyInvalidatedException) {
            throw e
        } catch (e: UserNotAuthenticatedException) {
            throw e
        } catch (e: Exception) {
            if (padding == SmimeKeyTransport.OAEP_SHA256) throw SmimeKeysException.Unsupported()
            throw SmimeKeysException.Failed(DECRYPT)
        }

    override fun validateChain(
        chain: List<ByteArray>,
        at: Long,
        usage: SmimeChainUsage,
    ): SmimeChainStatus = if (isMainThread()) SmimeChainStatus.FAILED else validator.validate(chain, at, usage)

    /**
     * Refuses the main thread, then runs [block] and turns every failure into a [SmimeKeysException], by class only,
     * with [reason] for one that has no type of its own. No new exception gets a cause.
     */
    private inline fun <T> guard(
        reason: String,
        block: () -> T,
    ): T {
        if (isMainThread()) throw SmimeKeysException.Failed(MAIN_THREAD)
        return try {
            block()
        } catch (e: SmimeKeysException) {
            throw e
        } catch (e: KeyPermanentlyInvalidatedException) {
            throw SmimeKeysException.Invalidated()
        } catch (e: UserNotAuthenticatedException) {
            throw SmimeKeysException.AuthenticationRequired()
        } catch (e: UnrecoverableKeyException) {
            // Failed, not Invalidated, as GuardedKeyWrap: KeyStore.getKey also throws it when the key store is
            // briefly unreachable.
            throw SmimeKeysException.Failed(KEYSTORE)
        } catch (e: KeyStoreException) {
            throw SmimeKeysException.Failed(KEYSTORE)
        } catch (e: Exception) {
            throw SmimeKeysException.Failed(reason)
        }
    }

    companion object {
        /** Held while a key is stored or deleted, by every instance in the process. */
        private val LOCK = Any()

        /** The prefix of every alias the core names (`smime::key_alias`); no other alias is listed. */
        const val ALIAS_PREFIX = "mailcrane-smime-"

        /** The `Failed` reason for a call on the main thread. */
        const val MAIN_THREAD = "MainThread"

        /** The `Failed` reason for every key-transport failure. */
        const val DECRYPT = "decrypt"
        const val SIGN = "sign"
        const val DIGEST_LENGTH = "digest length"
        const val KEYSTORE = "keystore"
        const val IMPORT = "import"

        /** The size of the OAEP-SHA-256 probe: a content key's. */
        private const val PROBE_BYTES = 32

        private const val RSA = "RSA"

        private fun isRsa(algorithm: SmimeSignatureAlgorithm): Boolean =
            when (algorithm) {
                SmimeSignatureAlgorithm.RSA_PKCS1_SHA256,
                SmimeSignatureAlgorithm.RSA_PKCS1_SHA384,
                SmimeSignatureAlgorithm.RSA_PKCS1_SHA512,
                -> true
                SmimeSignatureAlgorithm.ECDSA_SHA256, SmimeSignatureAlgorithm.ECDSA_SHA384 -> false
            }

        /** The digest's length in bytes, as `SignatureAlgorithm::digest_len`. */
        internal fun digestLength(algorithm: SmimeSignatureAlgorithm): Int =
            when (algorithm) {
                SmimeSignatureAlgorithm.RSA_PKCS1_SHA256, SmimeSignatureAlgorithm.ECDSA_SHA256 -> 32
                SmimeSignatureAlgorithm.RSA_PKCS1_SHA384, SmimeSignatureAlgorithm.ECDSA_SHA384 -> 48
                SmimeSignatureAlgorithm.RSA_PKCS1_SHA512 -> 64
            }

        /**
         * The DER of a DigestInfo up to the digest itself (RFC 8017, 9.2, note 1): `SEQUENCE { SEQUENCE { OID, NULL },
         * OCTET STRING (length) }`. Empty for ECDSA.
         */
        internal fun digestInfoPrefix(algorithm: SmimeSignatureAlgorithm): ByteArray =
            when (algorithm) {
                SmimeSignatureAlgorithm.RSA_PKCS1_SHA256 -> SHA256_PREFIX.copyOf()
                SmimeSignatureAlgorithm.RSA_PKCS1_SHA384 -> SHA384_PREFIX.copyOf()
                SmimeSignatureAlgorithm.RSA_PKCS1_SHA512 -> SHA512_PREFIX.copyOf()
                SmimeSignatureAlgorithm.ECDSA_SHA256, SmimeSignatureAlgorithm.ECDSA_SHA384 -> ByteArray(0)
            }

        private fun hex(text: String): ByteArray = text.chunked(2).map { it.toInt(16).toByte() }.toByteArray()

        private val SHA256_PREFIX = hex("3031300d060960864801650304020105000420")
        private val SHA384_PREFIX = hex("3041300d060960864801650304020205000430")
        private val SHA512_PREFIX = hex("3051300d060960864801650304020305000440")

        private fun oaep(
            digest: String,
            mgf1: MGF1ParameterSpec,
        ): OAEPParameterSpec = OAEPParameterSpec(digest, "MGF1", mgf1, PSource.PSpecified.DEFAULT)
    }
}
