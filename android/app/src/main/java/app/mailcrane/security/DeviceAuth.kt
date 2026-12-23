package app.mailcrane.security

import android.content.Context
import android.os.Build
import androidx.biometric.BiometricManager
import androidx.biometric.BiometricManager.Authenticators.BIOMETRIC_STRONG
import androidx.biometric.BiometricManager.Authenticators.BIOMETRIC_WEAK
import androidx.biometric.BiometricManager.Authenticators.DEVICE_CREDENTIAL
import androidx.biometric.BiometricPrompt
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity

/**
 * The system unlock prompt: fingerprint or face, with the device's own PIN, pattern or password as
 * the fallback. Mailcrane keeps no PIN of its own.
 */
object DeviceAuth {
    // Strong biometrics combined with the device credential needs Android 11 (API 30); before
    // that the system only allows weak biometrics alongside it.
    private val authenticators: Int =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            BIOMETRIC_STRONG or DEVICE_CREDENTIAL
        } else {
            BIOMETRIC_WEAK or DEVICE_CREDENTIAL
        }

    /** Whether this device has a screen lock (or enrolled biometrics) the app lock can use. */
    fun available(context: Context): Boolean =
        BiometricManager.from(context).canAuthenticate(authenticators) == BiometricManager.BIOMETRIC_SUCCESS

    /** The tag androidx.biometric adds its prompt's fragment under (1.1.0's `BiometricPrompt.BIOMETRIC_FRAGMENT_TAG`). */
    private const val PROMPT_TAG = "androidx.biometric.BiometricFragment"

    /**
     * Whether a prompt is up in [activity] (#2777 review). The library keeps one answer callback per activity, so a
     * second prompt would take the first one's answer: a screen asks this before it shows its own. The library adds
     * the fragment before [prompt] returns, and removes it once the prompt closes.
     */
    fun showing(activity: FragmentActivity): Boolean =
        activity.supportFragmentManager.findFragmentByTag(PROMPT_TAG)?.let { it.isAdded && !it.isRemoving } == true

    /**
     * Shows the prompt. [onResult] gets true after a successful unlock, false if it was cancelled or
     * failed for good (a single wrong fingerprint just lets the user try again).
     */
    fun prompt(
        activity: FragmentActivity,
        title: String,
        onResult: (Boolean) -> Unit,
    ) {
        val info =
            BiometricPrompt.PromptInfo
                .Builder()
                .setTitle(title)
                .setAllowedAuthenticators(authenticators)
                .build()
        listen(activity, onResult).authenticate(info)
    }

    /**
     * Hands the answer of a prompt shown before [activity] was re-created (a rotation) to [onResult] (#2764): the
     * prompt outlives the old activity, its callback doesn't, so the new one registers its own.
     */
    fun listen(
        activity: FragmentActivity,
        onResult: (Boolean) -> Unit,
    ): BiometricPrompt {
        val callback =
            object : BiometricPrompt.AuthenticationCallback() {
                override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) = onResult(true)

                override fun onAuthenticationError(
                    errorCode: Int,
                    errString: CharSequence,
                ) = onResult(false)
            }
        return BiometricPrompt(activity, ContextCompat.getMainExecutor(activity), callback)
    }
}
