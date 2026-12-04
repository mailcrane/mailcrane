package app.mailcrane.security

import android.os.Looper
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.UserNotAuthenticatedException
import app.mailcrane.core.KeyWrapException
import app.mailcrane.core.KeyWrapPolicy
import app.mailcrane.core.KeyWrapState
import app.mailcrane.core.PlatformKeyWrap
import app.mailcrane.core.WrappedSecret
import java.security.KeyStoreException
import java.security.UnrecoverableKeyException
import javax.crypto.AEADBadTagException
import javax.crypto.Cipher
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * The platform's wrapping keys, one per [KeyWrapPolicy] (ADR 0010). The app's is [KeystoreWrapKeys] (its own
 * aliases, StrongBox, the screen-lock window; #675); unit tests use software keys.
 *
 * Called only by [GuardedKeyWrap], off the main thread.
 */
interface WrapKeys {
    /**
     * The policy's key, or null when it doesn't exist. A lookup that fails throws (a
     * `KeyStoreException`, an `UnrecoverableKeyException`); it never returns null for that. A key that's
     * permanently invalidated either loads (and `Cipher.init` throws `KeyPermanentlyInvalidatedException`) or
     * throws `KeyPermanentlyInvalidatedException` here, never a bare `UnrecoverableKeyException`, which maps to
     * a transient `Failed` (#1484).
     */
    fun load(policy: KeyWrapPolicy): SecretKey?

    /** Makes the policy's key. [GuardedKeyWrap] calls it only once it has seen there's none. */
    fun create(policy: KeyWrapPolicy)

    /** Deletes the policy's key. A missing key is not an error. */
    fun delete(policy: KeyWrapPolicy)
}

/**
 * The core's [PlatformKeyWrap] (#1425): AES-256-GCM over [keys], with a fresh [Cipher] per call and the
 * nonce picked by the provider.
 *
 * Every failure is a [KeyWrapException], mapped by the exception's class alone: never its message, and
 * with no cause chained, so no platform text reaches the core. Nothing here logs.
 *
 * Every call refuses to run on the main thread (`Failed("MainThread")`) rather than risk an ANR or a
 * StrongBox stall; the core calls it from its own threads. It never shows UI: an
 * [KeyWrapException.AuthenticationRequired] goes back to the caller, which prompts and retries (#529).
 * It's safe to call from several threads at once: nothing but the creation lock is shared.
 */
class GuardedKeyWrap(
    private val keys: WrapKeys,
    private val isMainThread: () -> Boolean = { Looper.getMainLooper().isCurrentThread },
) : PlatformKeyWrap {
    override fun keyState(policy: KeyWrapPolicy): KeyWrapState =
        guard {
            // Missing only when the lookup itself answered; a lookup that threw is mapped by guard.
            val key = keys.load(policy) ?: return@guard KeyWrapState.MISSING
            try {
                val probe = Cipher.getInstance(TRANSFORMATION)
                probe.init(Cipher.ENCRYPT_MODE, key)
                // init starts a Keystore operation: finish it (an empty input, so only a tag) rather than
                // leave it open until GC, where it counts against the app's operation limit.
                probe.doFinal()
            } catch (e: UserNotAuthenticatedException) {
                // The key is there; asking for its state never needs the screen lock.
            }
            KeyWrapState.PRESENT
        }

    override fun createKey(policy: KeyWrapPolicy): Unit =
        guard {
            // Looked up again once the lock is held (the core has just seen no key), so two first calls at
            // once make one key: a second key would replace the first, and what the first wrapped would be lost.
            synchronized(CREATE_LOCK) {
                if (keys.load(policy) == null) keys.create(policy)
            }
        }

    // Under the same lock as createKey, so a delete never lands between another call's check and create.
    override fun deleteKey(policy: KeyWrapPolicy): Unit =
        guard {
            synchronized(CREATE_LOCK) { keys.delete(policy) }
        }

    override fun wrap(
        policy: KeyWrapPolicy,
        aad: ByteArray,
        plaintext: ByteArray,
    ): WrappedSecret =
        try {
            guard {
                // A missing key is never made here: blobs it wrapped may still exist.
                val key = keys.load(policy) ?: throw KeyWrapException.Invalidated()
                val cipher = Cipher.getInstance(TRANSFORMATION)
                cipher.init(Cipher.ENCRYPT_MODE, key)
                cipher.updateAAD(aad)
                val ciphertext = cipher.doFinal(plaintext)
                WrappedSecret(nonce = cipher.iv, ciphertext = ciphertext)
            }
        } finally {
            plaintext.fill(0)
        }

    override fun unwrap(
        policy: KeyWrapPolicy,
        aad: ByteArray,
        nonce: ByteArray,
        ciphertext: ByteArray,
    ): ByteArray =
        guard {
            val key = keys.load(policy) ?: throw KeyWrapException.Invalidated()
            // Checked before Cipher.init: a provider may take another nonce length, or throw something else.
            if (nonce.size != NONCE_BYTES || ciphertext.size < TAG_BYTES) throw KeyWrapException.Mismatch()
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(TAG_BYTES * 8, nonce))
            cipher.updateAAD(aad)
            cipher.doFinal(ciphertext)
        }

    /**
     * Refuses the main thread, then runs [block] and turns every failure into a [KeyWrapException], by
     * class only. No new exception gets a cause.
     */
    private inline fun <T> guard(block: () -> T): T {
        if (isMainThread()) throw KeyWrapException.Failed(MAIN_THREAD)
        return try {
            block()
        } catch (e: KeyWrapException) {
            throw e
        } catch (e: KeyPermanentlyInvalidatedException) {
            throw KeyWrapException.Invalidated()
        } catch (e: UnrecoverableKeyException) {
            // Failed, not Invalidated (spec amended by the lead, 4 Dec): KeyStore.getKey also throws it
            // when the key store is briefly unreachable, and Invalidated lets the core clear secrets for good.
            throw KeyWrapException.Failed(reasonOf(e))
        } catch (e: UserNotAuthenticatedException) {
            throw KeyWrapException.AuthenticationRequired()
        } catch (e: AEADBadTagException) {
            // Not Invalidated (KeystoreSecretStore's choice): per the KeyWrap contract a bad tag is a
            // blob that doesn't match, and Invalidated would let the core clear the secret for good.
            throw KeyWrapException.Mismatch()
        } catch (e: KeyStoreException) {
            // The key store can't be reached right now (direct boot, a daemon restart): transient.
            throw KeyWrapException.Failed(reasonOf(e))
        } catch (e: Exception) {
            throw KeyWrapException.Failed(reasonOf(e))
        }
    }

    private fun reasonOf(e: Exception): String = e.javaClass.simpleName.ifEmpty { "Exception" }

    companion object {
        /** Held while a key is made, by every instance in the process (keys are made rarely). */
        private val CREATE_LOCK = Any()

        /** The `Failed` reason for a call on the main thread. */
        const val MAIN_THREAD = "MainThread"
        private const val TRANSFORMATION = "AES/GCM/NoPadding"
        private const val NONCE_BYTES = 12
        private const val TAG_BYTES = 16
    }
}
