package app.mailcrane.security

import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.security.keystore.StrongBoxUnavailableException
import androidx.annotation.RequiresApi
import app.mailcrane.core.KeyWrapPolicy
import java.security.KeyStore
import java.security.KeyStoreException
import java.security.UnrecoverableKeyException
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey

/**
 * The platform's wrapping keys for secrets at rest (ADR 0010, #675): two dedicated, non-extractable AES-256-GCM
 * keys in `AndroidKeyStore`, one per [KeyWrapPolicy]. They never leave the Keystore.
 *
 * - [KeyWrapPolicy.PLAIN] is [PLAIN_ALIAS]: usable whenever the device has been unlocked once.
 * - [KeyWrapPolicy.SCREEN_LOCK] is [SCREEN_LOCK_ALIAS]: needs the screen lock (or a strong biometric) within
 *   [SCREEN_LOCK_VALIDITY_SECONDS], for the per-account "Require screen lock to decrypt" (#529).
 *
 * Neither is [KeystoreSecretStore.KEY_ALIAS], which keeps account passwords and tokens, so background sync never
 * waits for the screen lock. Keys are made in StrongBox when the device has it, and in the TEE otherwise.
 *
 * Only [GuardedKeyWrap] calls this: it holds the creation lock (so two first calls make one key), maps every
 * exception to a typed error by class, and keeps the calls off the main thread. Nothing here logs.
 */
class KeystoreWrapKeys internal constructor(
    private val plainAlias: String,
    private val screenLockAlias: String,
    /** Makes a key from its spec; tests swap it to check the specs and the StrongBox fallback. */
    private val generate: (KeyGenParameterSpec) -> Unit = ::generateInKeystore,
) : WrapKeys {
    constructor() : this(PLAIN_ALIAS, SCREEN_LOCK_ALIAS)

    private fun alias(policy: KeyWrapPolicy): String =
        when (policy) {
            KeyWrapPolicy.PLAIN -> plainAlias
            KeyWrapPolicy.SCREEN_LOCK -> screenLockAlias
        }

    private fun keyStore(): KeyStore = KeyStore.getInstance(ANDROID_KEY_STORE).apply { load(null) }

    override fun load(policy: KeyWrapPolicy): SecretKey? {
        val key =
            try {
                keyStore().getKey(alias(policy), null)
            } catch (e: UnrecoverableKeyException) {
                // An invalidated key is Invalidated, not the transient Failed an UnrecoverableKeyException maps to
                // (#1484): told apart by the cause's class only, never the message.
                if (causedByInvalidation(e)) throw KeyPermanentlyInvalidatedException()
                throw e
            } ?: return null
        // Something else under our alias is a broken store, not a missing key: making a key would replace it.
        return key as? SecretKey ?: throw KeyStoreException()
    }

    override fun create(policy: KeyWrapPolicy) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P && createInStrongBox(policy)) return
        generate(spec(policy, strongBox = false))
    }

    /** Makes the key in StrongBox; false when the device has none, so the caller falls back to the TEE. */
    @RequiresApi(Build.VERSION_CODES.P)
    private fun createInStrongBox(policy: KeyWrapPolicy): Boolean =
        try {
            generate(spec(policy, strongBox = true))
            true
        } catch (e: StrongBoxUnavailableException) {
            false
        }

    override fun delete(policy: KeyWrapPolicy) {
        val store = keyStore()
        if (store.containsAlias(alias(policy))) store.deleteEntry(alias(policy))
    }

    /** The key's parameters: AES-256-GCM, a nonce the Keystore picks, and the policy's screen-lock window. */
    internal fun spec(
        policy: KeyWrapPolicy,
        strongBox: Boolean,
    ): KeyGenParameterSpec {
        val builder =
            KeyGenParameterSpec
                .Builder(alias(policy), KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(KEY_BITS)
                // The Keystore generates the IV for every encryption; a caller can't supply one.
                .setRandomizedEncryptionRequired(true)
        if (strongBox && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) builder.setIsStrongBoxBacked(true)
        if (policy == KeyWrapPolicy.SCREEN_LOCK) {
            builder.setUserAuthenticationRequired(true)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                builder.setUserAuthenticationParameters(
                    SCREEN_LOCK_VALIDITY_SECONDS,
                    KeyProperties.AUTH_DEVICE_CREDENTIAL or KeyProperties.AUTH_BIOMETRIC_STRONG,
                )
            } else {
                @Suppress("DEPRECATION")
                builder.setUserAuthenticationValidityDurationSeconds(SCREEN_LOCK_VALIDITY_SECONDS)
            }
        }
        return builder.build()
    }

    companion object {
        /** The key for [KeyWrapPolicy.PLAIN] (ADR 0010). */
        const val PLAIN_ALIAS = "mailcrane_at_rest_v1"

        /** The key for [KeyWrapPolicy.SCREEN_LOCK] (ADR 0010). */
        const val SCREEN_LOCK_ALIAS = "mailcrane_at_rest_auth_v1"

        /** How long the screen-lock key stays usable after the screen lock or a strong biometric (ADR 0010). */
        const val SCREEN_LOCK_VALIDITY_SECONDS = 30

        private const val ANDROID_KEY_STORE = "AndroidKeyStore"
        private const val KEY_BITS = 256

        private fun generateInKeystore(spec: KeyGenParameterSpec) {
            KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEY_STORE).run {
                init(spec)
                generateKey()
            }
        }

        /** Whether [e]'s cause chain holds a [KeyPermanentlyInvalidatedException]; by class, never by message. */
        internal fun causedByInvalidation(e: Throwable): Boolean {
            var cause = e.cause
            var depth = 0
            while (cause != null && depth < MAX_CAUSE_DEPTH) {
                if (cause is KeyPermanentlyInvalidatedException) return true
                cause = cause.cause
                depth++
            }
            return false
        }

        private const val MAX_CAUSE_DEPTH = 8
    }
}
