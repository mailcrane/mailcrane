package app.mailcrane.security

import android.os.Build
import android.security.keystore.KeyInfo
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.security.keystore.KeyProtection
import android.security.keystore.StrongBoxUnavailableException
import androidx.annotation.RequiresApi
import app.mailcrane.core.SmimeKeyAlgorithm
import java.security.KeyFactory
import java.security.KeyStore
import java.security.KeyStoreException
import java.security.PrivateKey
import java.security.PublicKey
import java.security.UnrecoverableKeyException
import java.security.cert.X509Certificate
import java.security.spec.PKCS8EncodedKeySpec

/**
 * Where the S/MIME private keys live. The app's is [KeystoreSmimeKeys] (AndroidKeyStore, #666); unit tests use
 * software keys. Called only by [GuardedSmimeKeys], off the main thread; it does the signing and decrypting itself
 * with the [PrivateKey] handle this returns, which for AndroidKeyStore never holds the key's bytes.
 */
interface SmimeKeyEntries {
    /**
     * Stores [pkcs8] with [chain] (leaf first) under [alias], replacing any entry there. The caller zeroes [pkcs8]
     * afterwards; this keeps no reference to it.
     */
    fun import(
        alias: String,
        algorithm: SmimeKeyAlgorithm,
        pkcs8: ByteArray,
        chain: List<X509Certificate>,
    )

    /**
     * The key under [alias], or null when there's none. A lookup that fails throws (a `KeyStoreException`, an
     * `UnrecoverableKeyException`), and an invalidated key throws [KeyPermanentlyInvalidatedException]; it never
     * returns null for those.
     */
    fun load(alias: String): PrivateKey?

    /**
     * Whether any entry is stored under [alias], usable or not (an invalidated key counts). A lookup that fails
     * throws.
     */
    fun contains(alias: String): Boolean

    /**
     * The public key of the certificate stored with the key under [alias] (the chain's leaf), or null when there's
     * none. [GuardedSmimeKeys] encrypts its OAEP-SHA-256 probe to it.
     */
    fun publicKey(alias: String): PublicKey?

    /**
     * The certificate chain stored with the key under [alias] (leaf first, as [import] took it), or null when
     * there's none. Reads certificates only: never the private key, so never a prompt (#2430). A lookup that
     * fails throws.
     */
    fun certificateChain(alias: String): List<X509Certificate>?

    /** Deletes the entry under [alias]. A missing one is not an error. */
    fun delete(alias: String)

    /** Every alias in the store, of any name: [GuardedSmimeKeys] keeps only its own. */
    fun aliases(): List<String>

    /** Whether the key under [alias] is inside secure hardware (the TEE or StrongBox). */
    fun hardwareBacked(alias: String): Boolean
}

/**
 * The S/MIME private keys in `AndroidKeyStore` (ADR 0015, #666), one entry per alias the core names
 * (`mailcrane-smime-<account>-<FINGERPRINT>`): the key with its certificate chain, non-extractable, in
 * secure hardware: an EC key in StrongBox when the device has one (API 31+, the first level where `KeyProtection`
 * can ask for it) and the TEE otherwise, an RSA key in the TEE (StrongBox can't hold its digests).
 *
 * The key's bytes cross the app's memory once, at import: the core parsed the `.p12` and hands the PKCS #8 bytes
 * over, which [GuardedSmimeKeys] zeroes once this returns. The software [PrivateKey] built from them on the way in
 * can't be wiped (the platform's key classes don't support `destroy`); it's dropped at once. At rest, and while
 * signing or decrypting, the key stays in the Keystore.
 *
 * No user authentication is required (ADR 0010's invariant: nothing in the background prompts; a per-account lock is
 * a later decision), so removing the screen lock doesn't affect these keys.
 *
 * Never touches another alias: not [KeystoreWrapKeys]' nor [KeystoreSecretStore.KEY_ALIAS]. Nothing here logs.
 */
class KeystoreSmimeKeys internal constructor(
    /**
     * Stores an entry, [strongBox] saying whether [protection] asks for StrongBox (`KeyProtection` has no public
     * getter for it); tests swap it to check the StrongBox fallback.
     */
    private val store: (
        alias: String,
        entry: KeyStore.PrivateKeyEntry,
        protection: KeyProtection,
        strongBox: Boolean,
    ) -> Unit,
) : SmimeKeyEntries {
    constructor() : this(::storeInKeystore)

    private fun keyStore(): KeyStore = KeyStore.getInstance(ANDROID_KEY_STORE).apply { load(null) }

    override fun import(
        alias: String,
        algorithm: SmimeKeyAlgorithm,
        pkcs8: ByteArray,
        chain: List<X509Certificate>,
    ) {
        val keyAlgorithm =
            when (algorithm) {
                SmimeKeyAlgorithm.RSA -> KeyProperties.KEY_ALGORITHM_RSA
                SmimeKeyAlgorithm.ECDSA_P256, SmimeKeyAlgorithm.ECDSA_P384 -> KeyProperties.KEY_ALGORITHM_EC
            }
        val key = KeyFactory.getInstance(keyAlgorithm).generatePrivate(PKCS8EncodedKeySpec(pkcs8))
        val entry = KeyStore.PrivateKeyEntry(key, chain.toTypedArray())
        // RSA goes straight to the TEE: StrongBox takes only the digests NONE and SHA-256, and the RSA key needs
        // SHA-1, SHA-384 and SHA-512 too (OAEP-SHA-1, and the DigestInfo digests), so StrongBox would always refuse it.
        if (algorithm != SmimeKeyAlgorithm.RSA &&
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.S &&
            storeInStrongBox(alias, algorithm, entry)
        ) {
            return
        }
        store(alias, entry, protection(algorithm, strongBox = false), false)
    }

    /**
     * Stores the entry in StrongBox; false when the device has none or StrongBox refuses this key (of the EC curves
     * it holds only P-256), so the caller stores it in the TEE.
     */
    @RequiresApi(Build.VERSION_CODES.S)
    private fun storeInStrongBox(
        alias: String,
        algorithm: SmimeKeyAlgorithm,
        entry: KeyStore.PrivateKeyEntry,
    ): Boolean =
        try {
            store(alias, entry, protection(algorithm, strongBox = true), true)
            true
        } catch (e: StrongBoxUnavailableException) {
            false
        } catch (e: KeyStoreException) {
            // StrongBox can't take this curve; the TEE can.
            false
        }

    override fun load(alias: String): PrivateKey? {
        val key =
            try {
                keyStore().getKey(alias, null)
            } catch (e: UnrecoverableKeyException) {
                // Told apart by the cause's class only, never the message (#1484).
                if (KeystoreWrapKeys.causedByInvalidation(e)) throw KeyPermanentlyInvalidatedException()
                throw e
            } ?: return null
        // Something else under our alias is a broken store, not a missing key.
        return key as? PrivateKey ?: throw KeyStoreException()
    }

    override fun contains(alias: String): Boolean = keyStore().containsAlias(alias)

    override fun publicKey(alias: String): PublicKey? = keyStore().getCertificate(alias)?.publicKey

    override fun certificateChain(alias: String): List<X509Certificate>? =
        keyStore().getCertificateChain(alias)?.map {
            // Something other than an X.509 certificate under our alias is a broken store.
            it as? X509Certificate ?: throw KeyStoreException()
        }

    override fun delete(alias: String) {
        val store = keyStore()
        if (store.containsAlias(alias)) store.deleteEntry(alias)
    }

    override fun aliases(): List<String> = keyStore().aliases().toList()

    override fun hardwareBacked(alias: String): Boolean {
        val key = load(alias) ?: return false
        val info = KeyFactory.getInstance(key.algorithm, ANDROID_KEY_STORE).getKeySpec(key, KeyInfo::class.java)
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            info.securityLevel == KeyProperties.SECURITY_LEVEL_TRUSTED_ENVIRONMENT ||
                info.securityLevel == KeyProperties.SECURITY_LEVEL_STRONGBOX
        } else {
            @Suppress("DEPRECATION")
            info.isInsideSecureHardware
        }
    }

    companion object {
        private const val ANDROID_KEY_STORE = "AndroidKeyStore"

        /**
         * The key's protection (ADR 0015 amendment, #666). Purposes SIGN and DECRYPT for RSA, SIGN only for EC.
         * Digest NONE because the core hands over a digest it computed and the DigestInfo prefix is added before
         * signing; the named digests are for OAEP. From API 35 the key also names MGF1 with SHA-256
         * (`setMgf1Digests`), which the OAEP-SHA-256 key transport means. Below 35 the key can't name it, and
         * whether the platform decrypts OAEP-SHA-256 anyway is measured, not assumed: it does on API 34 (#2422);
         * where it can't, [GuardedSmimeKeys] finds out by its probe and answers `Unsupported`.
         */
        internal fun protection(
            algorithm: SmimeKeyAlgorithm,
            strongBox: Boolean,
        ): KeyProtection {
            val builder =
                when (algorithm) {
                    SmimeKeyAlgorithm.RSA ->
                        KeyProtection
                            .Builder(KeyProperties.PURPOSE_SIGN or KeyProperties.PURPOSE_DECRYPT)
                            .setSignaturePaddings(KeyProperties.SIGNATURE_PADDING_RSA_PKCS1)
                            .setEncryptionPaddings(
                                KeyProperties.ENCRYPTION_PADDING_RSA_PKCS1,
                                KeyProperties.ENCRYPTION_PADDING_RSA_OAEP,
                            ).setDigests(
                                KeyProperties.DIGEST_NONE,
                                KeyProperties.DIGEST_SHA1,
                                KeyProperties.DIGEST_SHA256,
                                KeyProperties.DIGEST_SHA384,
                                KeyProperties.DIGEST_SHA512,
                            ).apply {
                                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.VANILLA_ICE_CREAM) {
                                    setMgf1Digests(KeyProperties.DIGEST_SHA1, KeyProperties.DIGEST_SHA256)
                                }
                            }
                    SmimeKeyAlgorithm.ECDSA_P256, SmimeKeyAlgorithm.ECDSA_P384 ->
                        KeyProtection
                            .Builder(KeyProperties.PURPOSE_SIGN)
                            .setDigests(KeyProperties.DIGEST_NONE)
                }
            if (strongBox && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) builder.setIsStrongBoxBacked(true)
            return builder.build()
        }

        private fun storeInKeystore(
            alias: String,
            entry: KeyStore.PrivateKeyEntry,
            protection: KeyProtection,
            @Suppress("UNUSED_PARAMETER") strongBox: Boolean,
        ) {
            KeyStore.getInstance(ANDROID_KEY_STORE).apply { load(null) }.setEntry(alias, entry, protection)
        }
    }
}
