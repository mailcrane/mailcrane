package app.mailcrane.security

import android.app.Application
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.security.keystore.StrongBoxUnavailableException
import app.mailcrane.core.KeyWrapPolicy
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.security.ProviderException
import java.security.UnrecoverableKeyException

/**
 * #675: the key specs [KeystoreWrapKeys] asks the Keystore for, and its StrongBox fallback, with the key
 * generation swapped out (Robolectric has no AndroidKeyStore). The real Keystore is covered by the instrumented
 * `KeystoreWrapKeysDeviceTest`.
 */
@RunWith(RobolectricTestRunner::class)
// A plain Application: the app's own loads the native core, which unit tests don't have.
@Config(sdk = [35], application = Application::class)
class KeystoreWrapKeysTest {
    private val specs = mutableListOf<KeyGenParameterSpec>()

    private fun keys(generate: (KeyGenParameterSpec) -> Unit = { specs += it }) =
        KeystoreWrapKeys(KeystoreWrapKeys.PLAIN_ALIAS, KeystoreWrapKeys.SCREEN_LOCK_ALIAS, generate)

    @Test
    fun theAliasesAreAdr0010sAndNotTheSecretStores() {
        assertEquals("mailcrane_at_rest_v1", KeystoreWrapKeys.PLAIN_ALIAS)
        assertEquals("mailcrane_at_rest_auth_v1", KeystoreWrapKeys.SCREEN_LOCK_ALIAS)
        val all = setOf(KeystoreWrapKeys.PLAIN_ALIAS, KeystoreWrapKeys.SCREEN_LOCK_ALIAS, KeystoreSecretStore.KEY_ALIAS)
        assertEquals(3, all.size)
    }

    @Test
    fun bothKeysAreAes256GcmWithAKeystoreNonce() {
        for (policy in KeyWrapPolicy.entries) {
            val spec = keys().spec(policy, strongBox = false)
            assertEquals(256, spec.keySize)
            assertArrayEquals(arrayOf(KeyProperties.BLOCK_MODE_GCM), spec.blockModes)
            assertArrayEquals(arrayOf(KeyProperties.ENCRYPTION_PADDING_NONE), spec.encryptionPaddings)
            assertEquals(KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT, spec.purposes)
            assertTrue("the Keystore picks the IV", spec.isRandomizedEncryptionRequired)
        }
        assertEquals(KeystoreWrapKeys.PLAIN_ALIAS, keys().spec(KeyWrapPolicy.PLAIN, false).keystoreAlias)
        assertEquals(KeystoreWrapKeys.SCREEN_LOCK_ALIAS, keys().spec(KeyWrapPolicy.SCREEN_LOCK, false).keystoreAlias)
    }

    @Test
    fun onlyTheScreenLockKeyNeedsTheUserWithinTheWindow() {
        assertFalse(keys().spec(KeyWrapPolicy.PLAIN, false).isUserAuthenticationRequired)
        val spec = keys().spec(KeyWrapPolicy.SCREEN_LOCK, false)
        assertTrue(spec.isUserAuthenticationRequired)
        assertEquals(KeystoreWrapKeys.SCREEN_LOCK_VALIDITY_SECONDS, spec.userAuthenticationValidityDurationSeconds)
        assertEquals(
            KeyProperties.AUTH_DEVICE_CREDENTIAL or KeyProperties.AUTH_BIOMETRIC_STRONG,
            spec.userAuthenticationType,
        )
    }

    @Test
    fun aKeyIsMadeInStrongBoxFirst() {
        for (policy in KeyWrapPolicy.entries) {
            specs.clear()
            keys().create(policy)
            assertEquals(1, specs.size)
            assertTrue(specs.single().isStrongBoxBacked)
        }
    }

    @Test
    fun withoutStrongBoxTheKeyIsMadeInTheTee() {
        for (policy in KeyWrapPolicy.entries) {
            specs.clear()
            keys {
                specs += it
                if (it.isStrongBoxBacked) throw StrongBoxUnavailableException()
            }.create(policy)
            assertEquals(listOf(true, false), specs.map { it.isStrongBoxBacked })
            // The same key otherwise.
            assertEquals(specs[0].keystoreAlias, specs[1].keystoreAlias)
            assertEquals(specs[0].isUserAuthenticationRequired, specs[1].isUserAuthenticationRequired)
        }
    }

    @Test
    fun anyOtherFailureIsNotRetriedOutsideStrongBox() {
        val failing =
            keys {
                specs += it
                throw ProviderException("vendor text")
            }
        try {
            failing.create(KeyWrapPolicy.PLAIN)
            fail("expected the failure")
        } catch (e: ProviderException) {
            // GuardedKeyWrap maps it to Failed.
        }
        assertEquals(1, specs.size)
    }

    @Test
    fun anInvalidationIsFoundInTheCauseChainByClass() {
        val wrapped =
            UnrecoverableKeyException().apply {
                initCause(
                    RuntimeException(KeyPermanentlyInvalidatedException()),
                )
            }
        assertTrue(KeystoreWrapKeys.causedByInvalidation(wrapped))
        assertFalse(KeystoreWrapKeys.causedByInvalidation(UnrecoverableKeyException()))
        assertFalse(
            KeystoreWrapKeys.causedByInvalidation(
                UnrecoverableKeyException().apply { initCause(IllegalStateException("KeyPermanentlyInvalidated")) },
            ),
        )
    }
}
